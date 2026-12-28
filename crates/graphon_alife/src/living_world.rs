use crate::*;
use graphon_simulation::PersistentEntity;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

/// A scene-only session has no strategy, cognition or quests. The first
/// gameplay operation creates the requested service on the owner thread.
pub struct GameplayService<T> {
    instance: std::sync::OnceLock<Box<T>>,
    initialize: fn(u64) -> T,
    day_ticks: u64,
}

impl<T> GameplayService<T> {
    fn new(enabled: bool, day_ticks: u64, initialize: fn(u64) -> T) -> Self {
        let mut service = Self {
            instance: Default::default(),
            initialize,
            day_ticks,
        };
        if enabled {
            service.install(initialize(day_ticks));
        }
        service
    }
    pub fn initialized(&self) -> Option<&T> {
        self.instance.get().map(Box::as_ref)
    }
    fn install(&mut self, value: T) {
        self.instance = std::sync::OnceLock::from(Box::new(value));
    }
}
impl<T> std::ops::Deref for GameplayService<T> {
    type Target = T;
    fn deref(&self) -> &T {
        self.instance
            .get_or_init(|| Box::new((self.initialize)(self.day_ticks)))
    }
}
impl<T> std::ops::DerefMut for GameplayService<T> {
    fn deref_mut(&mut self) -> &mut T {
        if self.instance.get().is_none() {
            self.install((self.initialize)(self.day_ticks));
        }
        self.instance.get_mut().expect("initialized service")
    }
}

/// World simulation is owned by a logical play session, not a loaded region.
pub struct LivingWorld {
    pub system:
        graphon_simulation::SimulationSystem<SimulationRuntime, OnlineBridge, NavigationSystem>,
    pub lod: LodController,
    channel_plans: Vec<ChannelPlan>,
    pub spatial: AgentSpatialIndex,
    pub cognition: GameplayService<CognitionRuntime>,
    pub strategic: GameplayService<StrategicRuntime>,
    pub quests: GameplayService<QuestSystem>,
    pub debugger: SimulationDebugger,
    pub performance: BudgetHistory,
    pub adaptive_budget: AdaptiveBudget,
    lod_diagnostics: Vec<(LodDecision, Result<(), BridgeError>)>,
    lod_assessments: Vec<LodAssessment>,
}
#[derive(Clone, Debug, PartialEq)]
pub enum WorldSimulationError {
    Runtime(RuntimeError),
    Navigation(NavigationError),
    Registry(RegistryError),
    Bridge(BridgeError),
    Residency(ResidencyError),
    Cognition(CognitionError),
    Strategic(StrategicError),
    Quest(QuestError),
}
impl From<RuntimeError> for WorldSimulationError {
    fn from(e: RuntimeError) -> Self {
        Self::Runtime(e)
    }
}
impl From<NavigationError> for WorldSimulationError {
    fn from(e: NavigationError) -> Self {
        Self::Navigation(e)
    }
}
impl From<RegistryError> for WorldSimulationError {
    fn from(e: RegistryError) -> Self {
        Self::Registry(e)
    }
}
impl From<BridgeError> for WorldSimulationError {
    fn from(e: BridgeError) -> Self {
        Self::Bridge(e)
    }
}
impl From<ResidencyError> for WorldSimulationError {
    fn from(e: ResidencyError) -> Self {
        Self::Residency(e)
    }
}
impl From<CognitionError> for WorldSimulationError {
    fn from(e: CognitionError) -> Self {
        Self::Cognition(e)
    }
}
impl From<StrategicError> for WorldSimulationError {
    fn from(e: StrategicError) -> Self {
        Self::Strategic(e)
    }
}
impl From<QuestError> for WorldSimulationError {
    fn from(e: QuestError) -> Self {
        Self::Quest(e)
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LivingWorldCheckpoint {
    pub runtime: RuntimeCheckpoint,
    pub regions: Vec<RegionDefinition>,
    pub portals: Vec<Portal>,
    pub travel: Vec<OfflineTravel>,
    #[serde(default)]
    pub local_bakes: Vec<RegionNavBake>,
    #[serde(default)]
    pub lod: Vec<LodState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_lod: Option<ChannelLodCheckpoint>,
    #[serde(default)]
    pub travel_due: Vec<(AgentId, SimulationTick)>,
    #[serde(default)]
    pub topology_revision: u64,
    #[serde(default)]
    pub topology_seen: u64,
    #[serde(default)]
    pub portal_capacity: BTreeMap<PortalId, u32>,
    #[serde(default)]
    pub region_pins: Vec<(RegionId, Pin)>,
    #[serde(default)]
    pub cognition: Option<CognitionCheckpoint>,
    #[serde(default)]
    pub strategic: Option<StrategicCheckpoint>,
    #[serde(default)]
    pub quests: Option<QuestCheckpoint>,
    #[serde(default)]
    pub schema: u32,
    #[serde(default)]
    pub adaptive_budget: Option<AdaptiveBudget>,
}
impl LivingWorld {
    pub fn checkpoint(&self) -> LivingWorldCheckpoint {
        LivingWorldCheckpoint {
            runtime: self.system.runtime.checkpoint(),
            regions: self.system.navigation.regions().cloned().collect(),
            portals: self.system.navigation.portals().cloned().collect(),
            travel: self.system.navigation.travel.values().cloned().collect(),
            local_bakes: self.system.navigation.bakes(),
            lod: self.lod.checkpoint(),
            travel_due: self.system.navigation.scheduler.checkpoints().collect(),
            topology_revision: self.system.navigation.revision(),
            topology_seen: self.system.navigation.topology_seen,
            portal_capacity: self.system.navigation.portal_capacity.clone(),
            region_pins: self.system.residency.external_pins(),
            cognition: self
                .cognition
                .initialized()
                .map(CognitionRuntime::checkpoint),
            strategic: self
                .strategic
                .initialized()
                .map(StrategicRuntime::checkpoint),
            quests: self.quests.initialized().map(QuestSystem::checkpoint),
            schema: 2,
            adaptive_budget: Some(self.adaptive_budget),
            channel_lod: (!self.system.channel_lod.config().is_empty())
                .then(|| self.system.channel_lod.checkpoint()),
        }
    }
    pub fn restore(saved: LivingWorldCheckpoint) -> Result<Self, WorldSimulationError> {
        if saved.schema > 2 {
            return Err(QuestError::Invalid.into());
        }
        let mut world = Self::new(SimulationRuntime::restore(saved.runtime)?);
        world.system.navigation = NavigationSystem::from_definitions(saved.regions, saved.portals)?;
        for bake in saved.local_bakes {
            world.system.navigation.set_bake(bake)?;
        }
        if saved.topology_revision != 0 {
            world
                .system
                .navigation
                .restore_revision(saved.topology_revision)?;
        }
        for r in world.system.navigation.regions() {
            world.system.residency.register(r.id, r.scene)?;
        }
        for (portal, capacity) in saved.portal_capacity {
            world.set_portal_capacity(portal, capacity)?;
        }
        for (region, pin) in saved.region_pins {
            if matches!(pin, Pin::Agent(_)) {
                return Err(ResidencyError::InvalidEntities.into());
            }
            world.system.residency.pin(region, pin)?;
        }
        if saved.lod.iter().any(|s| {
            s.changed > world.system.runtime.clock().tick()
                || !world
                    .system
                    .runtime
                    .registry()
                    .get(s.agent)
                    .is_some_and(|r| r.is_alive())
        }) {
            return Err(NavigationError::InvalidRoute.into());
        }
        world.lod = LodController::restore(saved.lod).ok_or(NavigationError::InvalidRoute)?;
        if let Some(saved_channels) = saved.channel_lod {
            world.system.channel_lod = ChannelLodManager::restore_for_channels(
                saved_channels,
                world.system.runtime.clock().tick().get(),
                |channel, id| {
                    world
                        .system
                        .runtime
                        .registry()
                        .get(id)
                        .is_some_and(|r| r.is_alive())
                        || (channel == SimulationChannel::Rendering
                            && world
                                .system
                                .runtime
                                .registry()
                                .object(id)
                                .is_some_and(|r| r.lifecycle().existence().is_alive()))
                },
            )
            .ok_or(RegistryError::InvalidCheckpoint)?;
        }
        for mut t in saved.travel {
            let record = world
                .system
                .runtime
                .registry()
                .get(t.agent)
                .ok_or(RegistryError::MissingAgent)?;
            if !record.is_alive()
                || t.cursor > t.route.portals.len()
                || t.class >= 64
                || t.load_permille > 1000
                || t.speed_permille == 0
                || t.last_health_permille > 1000
                || (!t.route.local_paths.is_empty()
                    && t.route.local_paths.len() != t.route.portals.len())
                || t.route.local_paths.iter().flatten().any(|p| !p.valid())
                || t.wait_since.is_some_and(|x| x > t.last_tick)
                || t.last_tick > world.system.runtime.clock().tick()
                || world
                    .system
                    .navigation
                    .region(t.route.destination)
                    .is_none()
            {
                return Err(NavigationError::InvalidRoute.into());
            }
            if let Some(id) = t.route.portals.get(t.cursor) {
                let p = world
                    .system
                    .navigation
                    .portal(*id)
                    .ok_or(NavigationError::InvalidRoute)?;
                if p.from != record.region
                    || t.progress_units > p.travel_ticks * 1000
                    || t.local_progress_units > t.local_path().map_or(0, |p| p.travel_ticks * 1000)
                {
                    return Err(NavigationError::InvalidRoute.into());
                }
            } else if t.progress_units != 0 || t.status != TravelStatus::Arrived {
                return Err(NavigationError::InvalidRoute.into());
            }
            if saved.topology_revision == 0 {
                t.route.revision = 0;
            } else if t.route.revision > saved.topology_revision {
                return Err(NavigationError::InvalidRoute.into());
            }
            if world.system.navigation.travel.insert(t.agent, t).is_some() {
                return Err(NavigationError::InvalidRoute.into());
            }
        }
        let tick = world.system.runtime.clock().tick();
        for (id, due) in saved.travel_due {
            if due <= tick
                || !world.system.navigation.travel.contains_key(&id)
                || world.system.navigation.scheduler.deadline(id).is_some()
            {
                return Err(NavigationError::InvalidRoute.into());
            }
            world.queue_travel(id, due);
        }
        let missing: Vec<_> = world
            .system
            .navigation
            .travel
            .keys()
            .filter(|id| world.system.navigation.scheduler.deadline(**id).is_none())
            .copied()
            .collect();
        for id in missing {
            world.reschedule_travel(id, tick);
        }
        world.system.navigation.topology_seen = if saved.topology_revision == 0 {
            world.system.navigation.revision()
        } else {
            saved.topology_seen
        };
        if world.system.navigation.topology_seen > world.system.navigation.revision() {
            return Err(NavigationError::InvalidRoute.into());
        }
        if let Some(cognition) = saved.cognition {
            let tick = world.system.runtime.clock().tick();
            let day_ticks = (86_400_000_000u64 / world.system.runtime.clock().tick_micros()).max(1);
            world.cognition.install(CognitionRuntime::restore(
                cognition,
                world.system.runtime.registry(),
                tick,
                day_ticks,
            )?);
        }
        if let Some(strategy) = saved.strategic {
            world.strategic.install(StrategicRuntime::restore(
                strategy,
                world.system.runtime.registry(),
                world.system.runtime.clock().tick(),
            )?);
        }
        if let Some(quest) = saved.quests {
            world.quests.install(QuestSystem::restore(
                quest,
                world.system.runtime.clock().tick(),
            )?);
        }
        if let Some(budget) = saved.adaptive_budget {
            world.set_adaptive_budget(budget)?;
        }
        world.system.runtime.registry_mut().take_dirty();
        Ok(world)
    }
    pub fn sync_online<B: AgentBackend>(
        &mut self,
        backend: &mut B,
    ) -> Vec<(AgentId, Result<(), BridgeError>)> {
        let ids: Vec<_> = self.system.bridge.agents().collect();
        let results: Vec<(AgentId, Result<(), BridgeError>)> = ids
            .into_iter()
            .map(|id| {
                let alive = self
                    .system
                    .runtime
                    .registry()
                    .get(id)
                    .is_some_and(|r| r.is_alive());
                let result = if alive {
                    self.system.bridge.sync_observation(
                        self.system.runtime.registry_mut(),
                        backend,
                        id,
                    )
                } else {
                    self.system.bridge.reconcile_death(
                        self.system.runtime.registry(),
                        &mut self.system.residency,
                        backend,
                        id,
                    )
                };
                (id, result)
            })
            .collect();
        // Keep the registry dirty feed for the next simulation tick (health
        // changes can wake a sleeping travel job). Update online spatial facts
        // directly without draining unrelated changes.
        for (id, _) in &results {
            if let Some(r) = self
                .system
                .runtime
                .registry()
                .get(*id)
                .filter(|r| r.is_alive())
            {
                self.spatial.update(*id, r.region, r.position)
            } else {
                self.spatial.remove(*id);
                self.lod.forget(*id);
                self.system.channel_lod.forget(*id);
                let now = self.system.runtime.clock().tick();
                self.cognition
                    .cancel_with_registry(self.system.runtime.registry_mut(), *id, now);
                self.cancel_travel(*id);
            }
        }
        results
    }
    pub fn adopt_binding(
        &mut self,
        id: AgentId,
        binding: EntityBinding,
    ) -> Result<(), BridgeError> {
        self.system.bridge.adopt_existing(
            self.system.runtime.registry(),
            &mut self.system.residency,
            id,
            binding,
        )?;
        self.cognition
            .on_materialized(id, self.system.runtime.clock().tick());
        self.strategic.combat.stop_for(id);
        self.system.runtime.cancel(id);
        self.system.navigation.scheduler.cancel(id);
        if !self.lod.current(id).online() {
            self.lod
                .confirm(id, AiLod::Full, self.system.runtime.clock().tick());
        }
        self.reconcile_behavior(id, true);
        Ok(())
    }
    pub fn mark_dead(&mut self, id: AgentId) -> Result<(), RegistryError> {
        let record = self
            .system
            .runtime
            .registry()
            .get(id)
            .cloned()
            .ok_or(RegistryError::MissingAgent)?;
        if self.quests.protects(id, self.system.runtime.clock().tick()) {
            return Err(RegistryError::InvalidLifecycle);
        }
        self.system.runtime.apply_owner_command(Command {
            actor: id,
            expected_revision: record.revision,
            action: Action::SetHealth(0.),
        })?;
        let _ = self.strategic.events.emit(
            id.get(),
            self.system.runtime.clock().tick(),
            120,
            EventScope {
                region: Some(record.region),
                faction: record.faction,
                agent: Some(id),
            },
            WorldEventKind::Death { agent: id },
            0,
            true,
        );
        self.strategic.combat.stop_for(id);
        self.cognition.forget_logical_context(id);
        Ok(())
    }
    pub fn scene_only() -> Self {
        Self::new(SimulationRuntime::new(
            SimulationConfig::default(),
            SimulationRegistry::default(),
        ))
    }

    pub fn new(runtime: SimulationRuntime) -> Self {
        Self::from_system(graphon_simulation::SimulationSystem::new(runtime))
    }

    pub fn from_system(
        system: graphon_simulation::SimulationSystem<
            SimulationRuntime,
            OnlineBridge,
            NavigationSystem,
        >,
    ) -> Self {
        let runtime = &system.runtime;
        let enabled = runtime.config().is_enabled();
        let day_ticks = (86_400_000_000u64 / runtime.clock().tick_micros()).max(1);
        let mut spatial = AgentSpatialIndex::default();
        for r in runtime.registry().records().filter(|r| r.is_alive()) {
            spatial.update(r.id, r.region, r.position);
        }
        let max_work = runtime.config().settings().max_work_per_tick as usize;
        Self {
            system,
            lod: LodController::default(),
            channel_plans: Vec::new(),
            spatial,
            cognition: GameplayService::new(enabled, day_ticks, CognitionRuntime::new),
            strategic: GameplayService::new(enabled, day_ticks, |_| StrategicRuntime::default()),
            quests: GameplayService::new(enabled, day_ticks, |_| QuestSystem::new()),
            debugger: SimulationDebugger::default(),
            performance: BudgetHistory::new(2048),
            adaptive_budget: AdaptiveBudget {
                base: max_work,
                burst: 0,
                ..AdaptiveBudget::default()
            },
            lod_diagnostics: Vec::new(),
            lod_assessments: Vec::new(),
        }
    }
    /// Apply authored strategy transactionally: rejected definitions do not
    /// alter the live registry or any active system.
    pub fn set_adaptive_budget(
        &mut self,
        budget: AdaptiveBudget,
    ) -> Result<(), WorldSimulationError> {
        if !budget.valid()
            || budget.base.saturating_add(budget.burst)
                > self.system.runtime.config().settings().max_work_per_tick as usize
        {
            return Err(QuestError::Invalid.into());
        }
        self.adaptive_budget = budget;
        Ok(())
    }
    pub fn configure_strategy(&mut self, def: StrategicDefinition) -> Result<(), StrategicError> {
        let mut registry = self.system.runtime.registry().clone();
        let mut system = StrategicRuntime::default();
        system.configure(
            def,
            &mut registry,
            &self.system.navigation,
            &self.cognition,
            self.system.runtime.clock().tick(),
        )?;
        *self.system.runtime.registry_mut() = registry;
        self.strategic.install(system);
        Ok(())
    }
    pub fn set_observers(&mut self, volumes: &[ObservationVolume]) -> Result<(), StrategicError> {
        self.strategic.set_observers(volumes)
    }
    pub fn exchange(&mut self, terms: TradeTerms) -> Result<TradeReceipt, StrategicError> {
        let now = self.system.runtime.clock().tick();
        for (owner, items) in [(terms.from, &terms.from_items), (terms.to, &terms.to_items)] {
            if items
                .iter()
                .any(|line| self.quests.item_reserved(line.instance, owner, now))
            {
                return Err(StrategicError::Invalid);
            }
        }
        self.strategic
            .trade(terms, now, self.system.runtime.registry_mut())
    }
    pub fn issue_squad_order(
        &mut self,
        squad: SquadId,
        order: SquadOrder,
    ) -> Result<(), StrategicError> {
        let faction = self
            .strategic
            .squads
            .squad(squad)
            .ok_or(StrategicError::Unknown)?
            .faction;
        self.strategic.squads.issue(squad, order.clone())?;
        let _ = self.strategic.events.emit(
            squad.get(),
            self.system.runtime.clock().tick(),
            120,
            EventScope {
                region: Some(order.destination),
                faction,
                agent: None,
            },
            WorldEventKind::SquadOrder {
                squad,
                destination: order.destination,
            },
            0,
            false,
        );
        let agents: Vec<_> = self
            .strategic
            .squads
            .squad(squad)
            .unwrap()
            .roles
            .keys()
            .copied()
            .collect();
        for agent in agents {
            if self
                .quests
                .schedule_locked(agent, self.system.runtime.clock().tick())
            {
                continue;
            }
            let Some(r) = self.system.runtime.registry().get(agent).cloned() else {
                continue;
            };
            if r.life() == LifeState::Unmaterialized
                && r.region != order.destination
                && !self.system.navigation.travel.contains_key(&agent)
                && self
                    .strategic
                    .factions
                    .should_obey(&r, self.strategic.squads.squad(squad).unwrap().morale)
            {
                let _ = self.set_destination(agent, order.destination, 0, 1, 0);
            }
        }
        Ok(())
    }
    pub fn configure_quests(&mut self, seeds: &[QuestLeaseSeed]) -> Result<(), QuestError> {
        let now = self.system.runtime.clock().tick();
        let mut candidate = QuestSystem::restore(self.quests.checkpoint(), now)?;
        for seed in seeds {
            if !self
                .system
                .runtime
                .registry()
                .get(seed.owner)
                .is_some_and(|r| r.is_alive())
            {
                return Err(QuestError::Invalid);
            }
            candidate.claim(
                seed.quest,
                seed.owner,
                seed.constraint,
                seed.strength,
                seed.priority,
                now,
                seed.ttl_ticks,
            )?;
        }
        self.quests.install(candidate);
        for seed in seeds {
            match seed.constraint {
                QuestConstraint::Protect(agent) => self.strategic.population.protect(agent, true),
                QuestConstraint::NoCombat(agent) => {
                    self.strategic.combat.stop_for(agent);
                }
                QuestConstraint::Stay(agent, region) => {
                    if self
                        .system
                        .runtime
                        .registry()
                        .get(agent)
                        .is_some_and(|r| r.region != region)
                    {
                        self.cancel_travel(agent);
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
    pub fn finish_quest_task(
        &mut self,
        task: TaskId,
        actor: AgentId,
        player: bool,
    ) -> Result<(), QuestError> {
        self.quests.finish_task(task, actor, player)
    }
    pub fn enforce_quest_constraints(&mut self, id: AgentId) -> Result<(), QuestError> {
        let now = self.system.runtime.clock().tick();
        if self.quests.forbids_combat(id, now) {
            self.strategic.combat.stop_for(id);
        }
        if let Some(record) = self.system.runtime.registry().get(id) {
            if self.quests.audit_actor(record, now).is_empty() {
                Ok(())
            } else {
                Err(QuestError::Protected)
            }
        } else {
            Err(QuestError::Invalid)
        }
    }
    pub fn seed_cognition(&mut self) {
        self.cognition.seed(
            self.system.runtime.registry(),
            self.system.runtime.clock().tick(),
        );
    }
    pub fn initialize_decisions(&mut self) {
        self.seed_cognition();
        let ids: Vec<_> = self
            .system
            .runtime
            .registry()
            .records()
            .filter(|r| r.life() == LifeState::Unmaterialized)
            .map(|r| r.id)
            .collect();
        if let Ok(due) = self.system.runtime.clock().tick().checked_next() {
            for id in ids {
                let interval =
                    self.channel_interval(id, SimulationChannel::Behavior, AiLod::Strategic);
                let _ = self.system.runtime.schedule(ScheduledJob {
                    agent: id,
                    due,
                    priority: 0,
                    interval,
                });
            }
        }
    }
    pub fn take_loot_item(
        &mut self,
        source: AgentId,
        loot_revision: u64,
        item: ItemInstanceId,
        recipient: AgentId,
        recipient_revision: u64,
    ) -> Result<(), RegistryError> {
        if self
            .quests
            .item_reserved(item, recipient, self.system.runtime.clock().tick())
        {
            return Err(RegistryError::ClaimOccupied);
        }
        self.system.runtime.registry_mut().take_loot_item(
            source,
            loot_revision,
            item,
            recipient,
            recipient_revision,
        )
    }
    pub fn set_inventory(
        &mut self,
        id: AgentId,
        revision: u64,
        inventory: Vec<InventoryItem>,
    ) -> Result<(), RegistryError> {
        self.system
            .runtime
            .registry_mut()
            .set_inventory(id, revision, inventory)
    }
    pub fn set_intent(
        &mut self,
        id: AgentId,
        revision: u64,
        intent: Option<AgentIntent>,
    ) -> Result<(), RegistryError> {
        self.system
            .runtime
            .registry_mut()
            .set_intent(id, revision, intent)
    }
    pub fn handoff_state(&self, id: AgentId) -> Option<AgentHandoffState> {
        self.system
            .runtime
            .registry()
            .get(id)
            .map(AgentHandoffState::from_record)
    }
    pub fn set_handoff_state(
        &mut self,
        id: AgentId,
        revision: u64,
        state: AgentHandoffState,
    ) -> Result<(), RegistryError> {
        let record = self
            .system
            .runtime
            .registry()
            .get(id)
            .ok_or(RegistryError::MissingAgent)?;
        let region = record.region;
        let position = record.position;
        self.system
            .runtime
            .registry_mut()
            .apply_online_state(id, revision, region, position, state)
    }
    fn channel_interval(&self, id: AgentId, channel: SimulationChannel, fallback: AiLod) -> u64 {
        let lod = self
            .system
            .channel_lod
            .current(channel, id)
            .unwrap_or(fallback);
        self.system
            .runtime
            .registry()
            .get(id)
            .map(|r| r.simulation_profile)
            .unwrap_or_default()
            .interval_ticks(lod, self.system.runtime.clock().tick_micros())
    }
    pub fn runtime(&self) -> &SimulationRuntime {
        &self.system.runtime
    }
    pub fn runtime_mut(&mut self) -> &mut SimulationRuntime {
        &mut self.system.runtime
    }
    /// Maximum completed arrivals per portal per logical tick. Zero closes
    /// traffic admission without invalidating the topology. Absent = unlimited.
    pub fn portal_capacity(&self, id: PortalId) -> Option<u32> {
        self.system.navigation.portal_capacity.get(&id).copied()
    }
    pub fn set_portal_capacity(
        &mut self,
        id: PortalId,
        capacity: u32,
    ) -> Result<(), NavigationError> {
        self.system.navigation.set_capacity(id, capacity)
    }
    pub fn travel(&self, id: AgentId) -> Option<&OfflineTravel> {
        self.system.navigation.travel.get(&id)
    }
    fn queue_travel(&mut self, id: AgentId, due: SimulationTick) {
        self.system.navigation.scheduler.queue(id, due);
    }
    fn reschedule_travel(&mut self, id: AgentId, tick: SimulationTick) {
        self.system.navigation.scheduler.cancel(id);
        if let Some(t) = self.system.navigation.travel.get(&id) {
            if self
                .system
                .runtime
                .registry()
                .get(id)
                .is_some_and(|r| r.life() == LifeState::Unmaterialized)
            {
                let cadence =
                    self.channel_interval(id, SimulationChannel::Navigation, self.lod.current(id));
                if let Some(delay) =
                    t.next_delay(&self.system.navigation, t.last_health_permille, cadence)
                {
                    if let Some(due) = tick.get().checked_add(delay) {
                        self.queue_travel(id, SimulationTick::new(due));
                    }
                }
            }
        }
    }
    pub fn set_destination(
        &mut self,
        id: AgentId,
        destination: RegionId,
        class: u8,
        danger_weight: u32,
        load_permille: u16,
    ) -> Result<(), WorldSimulationError> {
        self.set_destination_profile(id, destination, class, danger_weight, load_permille, 1000)
    }
    pub fn set_destination_profile(
        &mut self,
        id: AgentId,
        destination: RegionId,
        class: u8,
        danger_weight: u32,
        load_permille: u16,
        speed_permille: u32,
    ) -> Result<(), WorldSimulationError> {
        if !self
            .quests
            .allowed_region(id, destination, self.system.runtime.clock().tick())
        {
            return Err(QuestError::Protected.into());
        }
        let r = self
            .system
            .runtime
            .registry()
            .get(id)
            .ok_or(RegistryError::MissingAgent)?;
        let danger_weight = danger_weight.saturating_add(
            self.strategic
                .factions
                .route_danger(r.faction, self.strategic.territories.owner(destination)),
        );
        let route = self
            .system
            .navigation
            .route(r.region, destination, class, danger_weight)?;
        self.install_route(
            id,
            route,
            class,
            danger_weight,
            load_permille,
            speed_permille,
        )
    }
    pub fn set_destination_from_paths(
        &mut self,
        id: AgentId,
        destination: RegionId,
        class: u8,
        danger_weight: u32,
        load_permille: u16,
        paths: &BTreeMap<PortalId, LocalPath>,
    ) -> Result<(), WorldSimulationError> {
        self.set_destination_from_paths_profile(
            id,
            destination,
            class,
            danger_weight,
            load_permille,
            1000,
            paths,
        )
    }
    pub fn set_destination_from_paths_profile(
        &mut self,
        id: AgentId,
        destination: RegionId,
        class: u8,
        danger_weight: u32,
        load_permille: u16,
        speed_permille: u32,
        paths: &BTreeMap<PortalId, LocalPath>,
    ) -> Result<(), WorldSimulationError> {
        if !self
            .quests
            .allowed_region(id, destination, self.system.runtime.clock().tick())
        {
            return Err(QuestError::Protected.into());
        }
        let r = self
            .system
            .runtime
            .registry()
            .get(id)
            .ok_or(RegistryError::MissingAgent)?;
        if paths.values().any(|p| {
            p.points.first().is_none_or(|point| {
                point
                    .iter()
                    .zip(r.position)
                    .map(|(x, y)| (f64::from(*x) - f64::from(y)).powi(2))
                    .sum::<f64>()
                    > 4.
            })
        }) {
            return Err(NavigationError::InvalidRoute.into());
        }
        let danger_weight = danger_weight.saturating_add(
            self.strategic
                .factions
                .route_danger(r.faction, self.strategic.territories.owner(destination)),
        );
        let route = self.system.navigation.route_from_paths(
            r.region,
            destination,
            class,
            danger_weight,
            paths,
        )?;
        self.install_route(
            id,
            route,
            class,
            danger_weight,
            load_permille,
            speed_permille,
        )
    }
    fn install_route(
        &mut self,
        id: AgentId,
        route: Route,
        class: u8,
        danger_weight: u32,
        load_permille: u16,
        speed_permille: u32,
    ) -> Result<(), WorldSimulationError> {
        if load_permille > 1000 || speed_permille == 0 {
            return Err(NavigationError::InvalidRoute.into());
        }
        let r = self
            .system
            .runtime
            .registry()
            .get(id)
            .ok_or(RegistryError::MissingAgent)?;
        if r.life() != LifeState::Unmaterialized {
            return Err(RegistryError::InvalidLifecycle.into());
        }
        let tick = self.system.runtime.clock().tick();
        let mut travel = OfflineTravel::new(id, route, tick, class, danger_weight);
        travel.load_permille = load_permille;
        travel.speed_permille = speed_permille;
        travel.last_health_permille = health(r);
        self.system.navigation.travel.insert(id, travel);
        self.reschedule_travel(id, tick);
        Ok(())
    }
    pub fn mark_travel_unreachable(&mut self, id: AgentId) {
        if let Some(t) = self.system.navigation.travel.get_mut(&id) {
            t.status = TravelStatus::Unreachable;
        }
        self.system.navigation.scheduler.cancel(id);
    }
    pub fn cancel_travel(&mut self, id: AgentId) {
        self.system.navigation.travel.remove(&id);
        self.system.navigation.scheduler.cancel(id);
    }
    /// After local locomotion reaches an exit, return to offline ownership
    /// without restarting the completed approach or portal duration.
    pub fn resume_at_exit(&mut self, id: AgentId) -> Result<(), NavigationError> {
        let t = self
            .system
            .navigation
            .travel
            .get_mut(&id)
            .ok_or(NavigationError::InvalidRoute)?;
        if let Some(path) = t.local_path() {
            t.local_progress_units = path.travel_ticks * 1000;
        }
        t.departing = true;
        t.last_tick = self.system.runtime.clock().tick();
        self.reschedule_travel(id, self.system.runtime.clock().tick());
        Ok(())
    }
    pub fn depart_online_at_exit<B: AgentBackend>(
        &mut self,
        backend: &mut B,
        id: AgentId,
    ) -> Result<(), BridgeError> {
        if self.system.navigation.travel.get(&id).is_none() {
            return Err(BridgeError::Stale);
        }
        self.system.bridge.dematerialize(
            self.system.runtime.registry_mut(),
            &mut self.system.residency,
            backend,
            id,
        )?;
        self.cognition
            .on_dematerialized(id, self.system.runtime.clock().tick());
        self.strategic.trade.release_agent(id);
        let tick = self.system.runtime.clock().tick();
        self.lod.confirm(id, AiLod::Abstract, tick);
        self.reconcile_behavior(id, false);
        self.resume_at_exit(id).map_err(|_| BridgeError::Stale)?;
        if let Ok(due) = tick.checked_next() {
            let interval = self.channel_interval(id, SimulationChannel::Behavior, AiLod::Abstract);
            let _ = self.system.runtime.schedule(ScheduledJob {
                agent: id,
                due,
                priority: 0,
                interval,
            });
        }
        Ok(())
    }
    /// Tick observer is invoked after each committed tick, not once per frame.
    /// This preserves time semantics when catch-up executes multiple ticks.
    pub fn advance<E, F>(
        &mut self,
        dt: Duration,
        executor: &mut E,
        evaluate: F,
        reports: &mut Vec<TickReport>,
    ) -> Result<(), WorldSimulationError>
    where
        E: JobExecutor,
        F: Fn(&EvaluationJob) -> Action + Send + Sync + 'static,
    {
        self.advance_with_calendar(dt, executor, evaluate, reports, |_| None)
    }

    /// The optional season provider observes *each committed tick*, never wall time or
    /// uncommitted clock debt. Worlds without calendar rules do not invoke it.
    pub fn advance_with_calendar<E, F>(
        &mut self,
        dt: Duration,
        executor: &mut E,
        evaluate: F,
        reports: &mut Vec<TickReport>,
        mut season_at_micros: impl FnMut(u128) -> Option<CalendarSeason>,
    ) -> Result<(), WorldSimulationError>
    where
        E: JobExecutor,
        F: Fn(&EvaluationJob) -> Action + Send + Sync + 'static,
    {
        let travel = &mut self.system.navigation.travel;
        let navigation = &mut self.system.navigation.graph;
        let spatial = &mut self.spatial;
        let lod = &mut self.lod;
        let channels = &mut self.system.channel_lod;
        let scheduler = &mut self.system.navigation.scheduler;
        let topology = &mut self.system.navigation.topology_seen;
        let quantum = self.system.runtime.clock().tick_micros();
        let capacity = &self.system.navigation.portal_capacity;
        let cognition = &mut self.cognition;
        let strategic = &mut self.strategic;
        let debugger = &mut self.debugger;
        let seed = self.system.runtime.config().seed();
        let mut new_agents = Vec::new();
        let work_budget = self.adaptive_budget.budget(self.system.runtime.metrics());
        let quests = &mut self.quests;
        let mut failure = None;
        let result = self.system.runtime.advance_with_observer(
            dt,
            executor,
            evaluate,
            reports,
            |runtime, tick| {
                let registry = runtime.registry_mut();
                let dirty = registry.take_dirty();
                let trace_start = std::time::Instant::now();
                let changed = *topology != navigation.revision();
                let ids = scheduler.ready(tick, travel, dirty.iter().copied(), changed);
                *topology = navigation.revision();
                let mut admitted = PortalAdmission::default();
                for id in ids {
                    scheduler.cancel(id);
                    let Some(record) = registry.get(id).cloned() else {
                        travel.remove(&id);
                        spatial.remove(id);
                        continue;
                    };
                    if !record.is_alive() {
                        travel.remove(&id);
                        spatial.remove(id);
                        lod.forget(id);
                        channels.forget(id);
                        continue;
                    }
                    let state = travel.get_mut(&id).unwrap();
                    if record.life() != LifeState::Unmaterialized {
                        state.last_tick = tick;
                        continue;
                    }
                    if quests.schedule_locked(id, tick)
                        || !quests.allowed_region(id, state.route.destination, tick)
                    {
                        state.last_tick = tick;
                        if let Ok(next) = tick.checked_next() {
                            scheduler.queue(id, next);
                        }
                        continue;
                    }
                    let mut next = state.clone();
                    let mut region = record.region;
                    let mut pos = record.position;
                    let old_health = next.last_health_permille;
                    let mut claimed = Vec::new();
                    if let Err(e) = next.advance_with_gate(
                        navigation,
                        &mut region,
                        &mut pos,
                        tick,
                        old_health,
                        |portal, _| admitted.try_reserve(capacity, portal, &mut claimed),
                    ) {
                        admitted.rollback(claimed);
                        failure = Some(WorldSimulationError::Navigation(e));
                        if let Ok(t) = tick.checked_next() {
                            scheduler.queue(id, t);
                        }
                        continue;
                    }
                    next.last_health_permille = health(&record);
                    if !quests.allowed_region(id, region, tick) {
                        admitted.rollback(claimed);
                        state.last_tick = tick;
                        if let Ok(next) = tick.checked_next() {
                            scheduler.queue(id, next);
                        }
                        continue;
                    }
                    if region != record.region || pos != record.position {
                        if let Err(e) = registry.set_location(id, record.revision, region, pos) {
                            admitted.rollback(claimed);
                            failure = Some(e.into());
                            if let Ok(t) = tick.checked_next() {
                                scheduler.queue(id, t);
                            }
                            continue;
                        }
                    }
                    *state = next;
                    spatial.update(id, region, pos);
                    if let Some(delay) = state.next_delay(
                        navigation,
                        state.last_health_permille,
                        record.simulation_profile.interval_ticks(
                            channels
                                .current(SimulationChannel::Navigation, id)
                                .unwrap_or_else(|| lod.current(id)),
                            quantum,
                        ),
                    ) {
                        if let Some(t) = tick.get().checked_add(delay) {
                            scheduler.queue(id, SimulationTick::new(t));
                        }
                    }
                }
                quests.expire(tick);
                for (expired, alternative) in quests.resolve_deadlines(tick) {
                    debugger.record(TraceRecord {
                        tick,
                        agent: None,
                        stage: DebugStage::Events,
                        code: "quest_deadline".into(),
                        elapsed_micros: 0,
                        details: format!("task={} fallback={alternative:?}", expired.get()),
                    });
                }
                let nav_elapsed = trace_start.elapsed().as_micros().min(u64::MAX as u128) as u64;
                debugger.record(TraceRecord {
                    tick,
                    agent: None,
                    stage: DebugStage::Navigation,
                    code: "offline_advance".into(),
                    elapsed_micros: nav_elapsed,
                    details: format!("pending_routes={}", travel.len()),
                });
                let cognition_start = std::time::Instant::now();
                cognition.tick_with_lod_and_pose(
                    tick,
                    quantum,
                    registry,
                    work_budget,
                    |id| quests.schedule_locked(id, tick),
                    |id, terrain, job| !quests.terrain_reserved(terrain, job, id, tick),
                    |id| channels.current(SimulationChannel::Behavior, id),
                    |id| {
                        !travel.get(&id).is_some_and(|t| {
                            matches!(t.status, TravelStatus::Moving | TravelStatus::Waiting)
                        })
                    },
                );
                debugger.record(TraceRecord {
                    tick,
                    agent: None,
                    stage: DebugStage::Cognition,
                    code: "decision_tick".into(),
                    elapsed_micros: cognition_start.elapsed().as_micros().min(u64::MAX as u128)
                        as u64,
                    details: format!("work_budget={work_budget}"),
                });
                let strategy_start = std::time::Instant::now();
                if strategic.population.has_calendar_rules() {
                    let elapsed = u128::from(tick.get()) * u128::from(quantum);
                    strategic
                        .population
                        .set_calendar_season(season_at_micros(elapsed));
                }
                match strategic.tick(
                    tick,
                    quantum,
                    seed,
                    registry,
                    cognition,
                    navigation,
                    quests,
                    work_budget,
                ) {
                    Ok(progress) => {
                        for shortage in &progress.shortages {
                            if let Some(goal) = strategic.economic_goal(shortage.kind) {
                                let _ = quests.generate_from_shortage(
                                    shortage.item,
                                    goal,
                                    shortage.region,
                                    None,
                                    tick,
                                    1000,
                                    Vec::new(),
                                );
                            }
                        }
                        debugger.record(TraceRecord {
                            tick,
                            agent: None,
                            stage: DebugStage::Events,
                            code: "strategic_committed".into(),
                            elapsed_micros: strategy_start
                                .elapsed()
                                .as_micros()
                                .min(u64::MAX as u128)
                                as u64,
                            details: format!(
                                "combat={} territory={} shortage={} population={}",
                                progress.combat.len(),
                                progress.territories.len(),
                                progress.shortages.len(),
                                progress.population.len()
                            ),
                        });
                        new_agents.extend(progress.spawned);
                    }
                    Err(e) => failure = Some(WorldSimulationError::Strategic(e)),
                }
                // Strategic work may move or retire owners after cognition ran.
                cognition.reconcile_terrain_leases(registry, tick);
                // Only changed records update the spatial index.
                for id in dirty.into_iter().chain(registry.take_dirty()) {
                    if let Some(record) = registry.get(id).filter(|r| r.is_alive()) {
                        spatial.update(id, record.region, record.position)
                    } else {
                        spatial.remove(id);
                        lod.forget(id);
                        channels.forget(id);
                        travel.remove(&id);
                        scheduler.cancel(id);
                    }
                }
            },
        );
        result?;
        if let Some(e) = failure {
            return Err(e);
        }
        self.performance.observe(self.system.runtime.metrics());
        let metrics = self.system.runtime.metrics();
        let now = self.system.runtime.clock().tick();
        for (stage, nanos) in [
            (DebugStage::Scheduler, metrics.selection_nanos),
            (DebugStage::Cognition, metrics.evaluate_nanos),
            (DebugStage::Save, metrics.snapshot_nanos),
            (DebugStage::Events, metrics.commit_nanos),
        ] {
            self.debugger.record(TraceRecord {
                tick: now,
                agent: None,
                stage,
                code: "runtime_metric".into(),
                elapsed_micros: (nanos / 1000).min(u64::MAX as u128) as u64,
                details: format!(
                    "due={} deferred={} evaluated={} scratch_growths={}",
                    metrics.due_jobs,
                    metrics.deferred_jobs,
                    metrics.evaluated_jobs,
                    metrics.scratch_growths
                ),
            });
        }
        if !new_agents.is_empty() {
            self.cognition.seed(
                self.system.runtime.registry(),
                self.system.runtime.clock().tick(),
            );
            if let Ok(due) = self.system.runtime.clock().tick().checked_next() {
                for id in new_agents {
                    let interval =
                        self.channel_interval(id, SimulationChannel::Behavior, AiLod::Abstract);
                    let _ = self.system.runtime.schedule(ScheduledJob {
                        agent: id,
                        due,
                        priority: 0,
                        interval,
                    });
                }
            }
        }
        let migrants = self
            .strategic
            .population
            .migrations(self.system.runtime.registry(), work_budget / 8 + 1);
        for (agent, region) in migrants {
            if !self.system.navigation.travel.contains_key(&agent)
                && self
                    .quests
                    .allowed_region(agent, region, self.system.runtime.clock().tick())
            {
                let _ = self.set_destination(agent, region, 0, 1, 0);
            }
        }
        // Strategic directives are independent of loaded scenes. Issue bounded
        // squad orders from authored portal positions; never invent a rally point.
        let directives: Vec<_> = self
            .strategic
            .territories
            .directives()
            .iter()
            .take(work_budget / 8 + 1)
            .cloned()
            .collect();
        let now = self.system.runtime.clock().tick();
        for directive in directives {
            if !matches!(
                directive.action,
                StrategicAction::Defend
                    | StrategicAction::Capture
                    | StrategicAction::Reinforce
                    | StrategicAction::Supply
            ) {
                continue;
            }
            let candidate = self
                .strategic
                .squads
                .records()
                .find(|s| {
                    s.faction == Some(directive.faction)
                        && s.order.as_ref().is_none_or(|order| {
                            order.destination != directive.region
                                && order.priority < directive.priority.min(i32::MAX as u32) as i32
                                && now.get().saturating_sub(order.issued.get()) >= 10
                        })
                })
                .map(|s| s.id);
            let Some(squad) = candidate else { continue };
            let rally = self
                .system
                .navigation
                .portals()
                .find(|portal| portal.to == directive.region)
                .map(|portal| portal.entry)
                .or_else(|| {
                    let leader = self.strategic.squads.squad(squad)?.leader;
                    self.system
                        .runtime
                        .registry()
                        .get(leader)
                        .filter(|r| r.region == directive.region)
                        .map(|r| r.position)
                });
            let Some(rally) = rally else { continue };
            let _ = self.issue_squad_order(
                squad,
                SquadOrder {
                    destination: directive.region,
                    rally,
                    goal: None,
                    issued: now,
                    priority: directive.priority.min(i32::MAX as u32) as i32,
                },
            );
        }
        Ok(())
    }
    /// Configure at session creation, before first channel evaluation.
    pub fn configure_channel_lod(
        &mut self,
        config: ChannelLodConfig,
    ) -> Result<(), WorldSimulationError> {
        if !self.system.channel_lod.config().is_empty() {
            return Err(RegistryError::InvalidLifecycle.into());
        }
        self.system.channel_lod =
            ChannelLodManager::new(config).ok_or(RegistryError::InvalidRecord)?;
        Ok(())
    }
    pub fn channel_lod(&self) -> &ChannelLodManager {
        &self.system.channel_lod
    }
    pub fn channel_plans(&self) -> &[ChannelPlan] {
        &self.channel_plans
    }
    /// The physical host owns Rendering observation and synchronous application.
    pub fn rendering_lod_mut(&mut self) -> &mut ChannelLodManager {
        &mut self.system.channel_lod
    }
    pub fn publish_rendering_plan(&mut self, plan: ChannelPlan) {
        if plan.channel == SimulationChannel::Rendering {
            self.channel_plans
                .retain(|p| p.channel != SimulationChannel::Rendering);
            self.channel_plans.push(plan);
        }
    }
    /// A presentation transition is confirmed only when its host adapter
    /// accepts the work. Rejected transitions retain the last applied LOD.
    pub fn confirm_presentation_channel(
        &mut self,
        channel: SimulationChannel,
        mut apply: impl FnMut(graphon_simulation::ChannelDecision, Option<&EntityBinding>) -> bool,
    ) -> bool {
        if !matches!(
            channel,
            SimulationChannel::Physics
                | SimulationChannel::Animation
                | SimulationChannel::Perception
        ) {
            return false;
        }
        let Some(plan) = self
            .channel_plans
            .iter()
            .find(|p| p.channel == channel)
            .cloned()
        else {
            return false;
        };
        for &decision in &plan.decisions {
            let binding = self.system.bridge.binding(decision.entity);
            self.system
                .channel_lod
                .apply_with(&plan, decision, || apply(decision, binding));
        }
        true
    }
    pub fn presentation_channel(&self, id: AgentId, channel: SimulationChannel) -> Option<AiLod> {
        self.system.channel_lod.current(channel, id)
    }
    pub fn navigation_lod(&self, id: AgentId) -> AiLod {
        self.system
            .channel_lod
            .current(SimulationChannel::Navigation, id)
            .unwrap_or_else(|| self.lod.current(id))
    }
    pub fn navigation_interval(&self, id: AgentId) -> u64 {
        self.channel_interval(id, SimulationChannel::Navigation, self.lod.current(id))
    }
    pub fn behavior_lod(&self, id: AgentId) -> AiLod {
        self.system
            .channel_lod
            .current(SimulationChannel::Behavior, id)
            .unwrap_or_else(|| self.lod.current(id))
    }
    pub fn behavior_execution(&self, id: AgentId) -> ActionExecution {
        ActionExecution::from_lod(
            self.system.bridge.binding(id).is_some(),
            self.behavior_lod(id),
        )
    }
    fn reconcile_behavior(&mut self, id: AgentId, replay: bool) {
        let now = self.system.runtime.clock().tick();
        let mode = self.behavior_execution(id);
        let force = replay && mode == ActionExecution::Online;
        self.cognition.reconcile_execution(
            self.system.runtime.registry_mut(),
            id,
            mode,
            now,
            force,
        );
        if self
            .system
            .runtime
            .registry()
            .get(id)
            .is_some_and(|r| self.cognition.programs(r.archetype).is_some())
        {
            self.cognition.wake(id, now);
        }
    }
    pub fn complete_behavior(&mut self, token: ActionToken) -> Result<(), CognitionError> {
        if self.behavior_execution(token.agent) != ActionExecution::Online {
            return Err(CognitionError::Stale);
        }
        let now = self.system.runtime.clock().tick();
        self.cognition.complete(
            self.system.runtime.registry_mut(),
            token,
            ActionExecution::Online,
            now,
        )
    }
    pub fn fail_behavior(
        &mut self,
        token: ActionToken,
        reason: ActionFailure,
    ) -> Result<(), CognitionError> {
        if self.behavior_execution(token.agent) != ActionExecution::Online {
            return Err(CognitionError::Stale);
        }
        let now = self.system.runtime.clock().tick();
        self.cognition.fail_with_registry(
            self.system.runtime.registry_mut(),
            token,
            ActionExecution::Online,
            reason,
            now,
        )
    }
    pub fn advance_timed_behavior(&mut self, token: ActionToken) -> Result<(), CognitionError> {
        if self.behavior_execution(token.agent) != ActionExecution::Online {
            return Err(CognitionError::Stale);
        }
        let now = self.system.runtime.clock().tick();
        self.cognition
            .advance_timed_online(self.system.runtime.registry_mut(), token, now)
    }
    pub fn advance_portable_behavior(
        &mut self,
        token: ActionToken,
        pose: Option<graphon_behavior::runtime::BgPoseChange>,
    ) -> Result<(), CognitionError> {
        if self.behavior_execution(token.agent) != ActionExecution::Online {
            return Err(CognitionError::Stale);
        }
        if pose.is_some()
            && self
                .travel(token.agent)
                .is_some_and(|t| matches!(t.status, TravelStatus::Moving | TravelStatus::Waiting))
        {
            return Err(CognitionError::Stale);
        }
        let now = self.system.runtime.clock().tick();
        self.cognition.advance_timed_pose(
            self.system.runtime.registry_mut(),
            token,
            ActionExecution::Online,
            now,
            pose,
        )
    }
    pub fn set_behavior_progress(
        &mut self,
        token: ActionToken,
        cursor: u32,
    ) -> Result<(), CognitionError> {
        if self.behavior_execution(token.agent) != ActionExecution::Online {
            return Err(CognitionError::Stale);
        }
        let now = self.system.runtime.clock().tick();
        self.cognition.set_progress(
            self.system.runtime.registry_mut(),
            token,
            ActionExecution::Online,
            cursor,
            now,
        )
    }
    fn apply_channel_lod(&mut self, inputs: &[LodInput]) {
        self.channel_plans.clear();
        let tick = self.system.runtime.clock().tick();
        let channels: Vec<_> = self.system.channel_lod.config().keys().copied().collect();
        for channel in channels {
            if channel == SimulationChannel::Rendering {
                continue;
            }
            let logical = matches!(
                channel,
                SimulationChannel::Behavior | SimulationChannel::Navigation
            );
            let channel_inputs: Vec<_> = inputs
                .iter()
                .filter_map(|i| {
                    let r = self
                        .system
                        .runtime
                        .registry()
                        .get(i.agent)
                        .filter(|r| r.is_alive())?;

                    Some(ChannelInput {
                        entity: i.agent,
                        distance: i.distance,
                        resident: if logical {
                            i.resident
                        } else {
                            self.system.bridge.binding(i.agent).is_some()
                        },
                        critical: i.critical,
                        visible: i.visible,
                        audible: i.audible,
                        preference: r
                            .channel_preferences
                            .get(&channel)
                            .copied()
                            .unwrap_or_default(),
                    })
                })
                .collect();
            let debt = match channel {
                SimulationChannel::Behavior => self.system.runtime.metrics().oldest_due_age,
                SimulationChannel::Navigation => {
                    self.system.navigation.scheduler.oldest_due_age(tick)
                }
                _ => 0,
            };
            let Some(plan) =
                self.system
                    .channel_lod
                    .plan(channel, tick.get(), debt, &channel_inputs)
            else {
                continue;
            };
            // Physical channels remain policy-only
            // until their adapters exist. Do not mark their requests as applied.
            if logical {
                if let Ok(next) = tick.checked_next() {
                    for &d in &plan.decisions {
                        if !d.allowed || !self.system.channel_lod.confirm(&plan, d) {
                            continue;
                        }
                        match channel {
                            SimulationChannel::Behavior => {
                                let interval = self.channel_interval(d.entity, channel, d.desired);
                                self.reconcile_behavior(d.entity, false);
                                if self.system.bridge.binding(d.entity).is_none()
                                    && !self.system.runtime.set_job_interval(d.entity, interval)
                                {
                                    let _ = self.system.runtime.schedule(ScheduledJob {
                                        agent: d.entity,
                                        due: next,
                                        priority: 0,
                                        interval,
                                    });
                                }
                            }
                            SimulationChannel::Navigation => {
                                let old_due = self.system.navigation.scheduler.deadline(d.entity);
                                self.reschedule_travel(d.entity, tick);
                                if let Some(old) = old_due {
                                    if self
                                        .system
                                        .navigation
                                        .scheduler
                                        .deadline(d.entity)
                                        .is_some_and(|new| old < new)
                                    {
                                        self.queue_travel(d.entity, old);
                                    }
                                }
                            }
                            _ => unreachable!(),
                        }
                    }
                }
            }
            self.channel_plans.push(plan);
        }
    }
    pub fn lod_diagnostics(&self) -> &[(LodDecision, Result<(), BridgeError>)] {
        &self.lod_diagnostics
    }
    pub fn lod_assessments(&self) -> &[LodAssessment] {
        &self.lod_assessments
    }
    pub fn apply_lod<B: AgentBackend>(
        &mut self,
        config: LodConfig,
        inputs: &[LodInput],
        backend: &mut B,
    ) -> Vec<(AgentId, Result<(), BridgeError>)> {
        self.apply_lod_with_channels(config, inputs, inputs, backend)
    }
    pub fn apply_lod_with_channels<B: AgentBackend>(
        &mut self,
        config: LodConfig,
        inputs: &[LodInput],
        channel_inputs: &[LodInput],
        backend: &mut B,
    ) -> Vec<(AgentId, Result<(), BridgeError>)> {
        let tick = self.system.runtime.clock().tick();
        self.lod_assessments = self.lod.assess(config, tick, inputs);
        let decisions: Vec<_> = self
            .lod_assessments
            .iter()
            .filter(|a| a.allowed)
            .map(|a| a.decision)
            .collect();
        let mut results = Vec::new();
        self.lod_diagnostics.clear();
        for d in decisions {
            let record = self.system.runtime.registry().get(d.agent);
            if !record.is_some_and(|r| r.is_alive()) {
                self.lod.forget(d.agent);
                self.system.channel_lod.forget(d.agent);
                continue;
            }
            // Do not activate in the middle of an abstract portal crossing.
            let crossing = self
                .system
                .navigation
                .travel
                .get(&d.agent)
                .is_some_and(|t| {
                    (t.departing || t.progress_units != 0)
                        && matches!(t.status, TravelStatus::Moving | TravelStatus::Waiting)
                });
            let actual_online = self.system.bridge.binding(d.agent).is_some();
            let result = if d.desired.online() && !actual_online {
                if crossing {
                    Err(BridgeError::UnsafePosition)
                } else {
                    self.system.bridge.materialize(
                        self.system.runtime.registry_mut(),
                        &mut self.system.residency,
                        backend,
                        d.agent,
                    )
                }
            } else if !d.desired.online() && actual_online {
                self.system.bridge.dematerialize(
                    self.system.runtime.registry_mut(),
                    &mut self.system.residency,
                    backend,
                    d.agent,
                )
            } else {
                Ok(())
            };
            if result.is_ok() {
                if d.desired.online() != actual_online {
                    if d.desired.online() {
                        self.cognition.on_materialized(d.agent, tick);
                        self.strategic.combat.stop_for(d.agent);
                    } else {
                        self.cognition.on_dematerialized(d.agent, tick);
                        self.strategic.trade.release_agent(d.agent);
                    }
                }
                self.lod.confirm(d.agent, d.desired, tick);
                if d.desired.online() != actual_online {
                    self.reconcile_behavior(d.agent, false);
                }
                if d.desired.online() {
                    self.system.runtime.cancel(d.agent);
                    self.system.navigation.scheduler.cancel(d.agent);
                } else if let Ok(due) = tick.checked_next() {
                    let interval =
                        self.channel_interval(d.agent, SimulationChannel::Behavior, d.desired);
                    let _ = self.system.runtime.schedule(ScheduledJob {
                        agent: d.agent,
                        due,
                        priority: 0,
                        interval,
                    });
                    if actual_online {
                        if let Some(t) = self.system.navigation.travel.get_mut(&d.agent) {
                            t.last_tick = tick;
                        }
                    }
                    self.reschedule_travel(d.agent, tick);
                }
            }
            if self.debugger.enabled() {
                self.debugger.record(TraceRecord {
                    tick,
                    agent: Some(d.agent),
                    stage: DebugStage::LOD,
                    code: format!("{:?}", d.reason),
                    elapsed_micros: 0,
                    details: format!(
                        "{:?} -> {:?}; applied={}",
                        d.previous,
                        d.desired,
                        result.is_ok()
                    ),
                });
            }
            self.lod_diagnostics.push((d, result));
            results.push((d.agent, result));
        }
        self.apply_channel_lod(channel_inputs);
        results
    }
}

fn health(r: &AgentRecord) -> u16 {
    graphon_simulation::HealthState::new(r.health, r.max_health).map_or(0, |h| h.permille())
}
