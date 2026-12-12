//! Strategic A-Life orchestration, phase IV. CPU-only, opt-in and Play-owned.
//! Persistent state and event delivery do not depend on region residency.
use crate::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FactionStanding {
    pub a: FactionId,
    pub b: FactionId,
    pub score: i32,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FactionAssignment {
    pub agent: AgentId,
    pub faction: FactionId,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WalletDefinition {
    pub agent: AgentId,
    pub currency: u64,
    pub capacity_weight: Option<u64>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ShelterRule {
    pub region: RegionId,
    pub terrain: TerrainId,
    pub job: TaskId,
    pub minimum_threat: f32,
    pub ttl_ticks: u64,
    pub goal: Option<AssetUid>,
}
impl ShelterRule {
    pub fn valid(&self) -> bool {
        self.minimum_threat.is_finite()
            && (0.0..=1.0).contains(&self.minimum_threat)
            && self.ttl_ticks > 0
    }
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StrategicDefinition {
    pub factions: Vec<FactionPolicy>,
    pub standing: Vec<FactionStanding>,
    pub faction_members: Vec<FactionAssignment>,
    pub squads: Vec<SquadRecord>,
    pub territories: Vec<TerritoryRecord>,
    pub markets: Vec<Market>,
    pub supply_routes: Vec<SupplyRoute>,
    pub processing: Vec<ProcessingRecipe>,
    pub economic_goals: BTreeMap<EconomicTaskKind, AssetUid>,
    pub shelters: Vec<ShelterRule>,
    pub item_catalog: Vec<ItemDefinition>,
    pub wallets: Vec<WalletDefinition>,
    pub populations: Vec<PopulationSpawner>,
    pub combat_profiles: BTreeMap<AssetUid, CombatProfile>,
    pub events: Vec<WorldEvent>,
    pub subscriptions: Vec<EventSubscription>,
    #[serde(default)]
    pub automatic_combat: bool,
    #[serde(default)]
    pub protected_agents: BTreeSet<AgentId>,
}
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ObservationVolume {
    pub region: RegionId,
    pub position: [f32; 3],
    pub radius: f32,
}
impl ObservationVolume {
    pub fn contains(&self, region: RegionId, point: [f32; 3]) -> bool {
        self.region == region
            && self
                .position
                .iter()
                .zip(point)
                .map(|(a, b)| (f64::from(*a) - f64::from(b)).powi(2))
                .sum::<f64>()
                <= f64::from(self.radius).powi(2)
    }
    pub fn valid(&self) -> bool {
        self.radius.is_finite() && self.radius >= 0.0 && self.position.iter().all(|v| v.is_finite())
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StrategicCheckpoint {
    pub squads: SquadsCheckpoint,
    pub factions: FactionsCheckpoint,
    pub combat: CombatCheckpoint,
    pub territories: TerritoriesCheckpoint,
    pub trade: TradeCheckpoint,
    pub economy: EconomyCheckpoint,
    pub population: PopulationCheckpoint,
    pub events: EventsCheckpoint,
    pub combat_profiles: BTreeMap<AssetUid, CombatProfile>,
    pub automatic_combat: bool,
    #[serde(default)]
    pub hazards: BTreeMap<RegionId, (f32, SimulationTick)>,
    #[serde(default)]
    pub economic_goals: BTreeMap<EconomicTaskKind, AssetUid>,
    #[serde(default)]
    pub assigned_tasks: BTreeMap<TaskId, AgentId>,
    #[serde(default)]
    pub shelters: Vec<ShelterRule>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct EventDelivery {
    pub listener: u64,
    pub event: WorldEvent,
}
#[derive(Clone, Debug, Default)]
pub struct StrategicTick {
    pub spawned: Vec<AgentId>,
    pub deaths: Vec<AgentId>,
    pub combat: Vec<CombatReport>,
    pub territories: Vec<TerritoryTransition>,
    pub shortages: Vec<EconomicTask>,
    pub population: Vec<PopulationEvent>,
    pub events: Vec<WorldEvent>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StrategicError {
    Invalid,
    Unknown,
    Registry(RegistryError),
    Squad(SquadError),
    Faction(FactionError),
    Combat(CombatError),
    Territory(TerritoryError),
    Trade(TradeError),
    Economy(EconomyError),
    Population(PopulationError),
    Events(EventsError),
    Navigation(NavigationError),
}
impl From<RegistryError> for StrategicError {
    fn from(x: RegistryError) -> Self {
        Self::Registry(x)
    }
}
impl From<SquadError> for StrategicError {
    fn from(x: SquadError) -> Self {
        Self::Squad(x)
    }
}
impl From<FactionError> for StrategicError {
    fn from(x: FactionError) -> Self {
        Self::Faction(x)
    }
}
impl From<CombatError> for StrategicError {
    fn from(x: CombatError) -> Self {
        Self::Combat(x)
    }
}
impl From<TerritoryError> for StrategicError {
    fn from(x: TerritoryError) -> Self {
        Self::Territory(x)
    }
}
impl From<TradeError> for StrategicError {
    fn from(x: TradeError) -> Self {
        Self::Trade(x)
    }
}
impl From<EconomyError> for StrategicError {
    fn from(x: EconomyError) -> Self {
        Self::Economy(x)
    }
}
impl From<PopulationError> for StrategicError {
    fn from(x: PopulationError) -> Self {
        Self::Population(x)
    }
}
impl From<EventsError> for StrategicError {
    fn from(x: EventsError) -> Self {
        Self::Events(x)
    }
}
impl From<NavigationError> for StrategicError {
    fn from(x: NavigationError) -> Self {
        Self::Navigation(x)
    }
}

pub struct StrategicRuntime {
    pub squads: SquadSystem,
    pub factions: FactionSystem,
    pub combat: CombatSystem,
    pub territories: TerritorySystem,
    pub trade: TradeSystem,
    pub economy: EconomySystem,
    pub population: PopulationSystem,
    pub events: WorldEvents,
    pub combat_profiles: BTreeMap<AssetUid, CombatProfile>,
    pub automatic_combat: bool,
    pub hazards: BTreeMap<RegionId, (f32, SimulationTick)>,
    economic_goals: BTreeMap<EconomicTaskKind, AssetUid>,
    assigned_tasks: BTreeMap<TaskId, AgentId>,
    shelters: Vec<ShelterRule>,
    deliveries: Vec<EventDelivery>,
    observers: Vec<ObservationVolume>,
}
impl Default for StrategicRuntime {
    fn default() -> Self {
        Self {
            squads: SquadSystem::default(),
            factions: FactionSystem::default(),
            combat: CombatSystem::default(),
            territories: TerritorySystem::default(),
            trade: TradeSystem::default(),
            economy: EconomySystem::new(300).expect("nonzero interval"),
            population: PopulationSystem::default(),
            events: WorldEvents::new(4096, 1024),
            combat_profiles: BTreeMap::new(),
            automatic_combat: false,
            hazards: BTreeMap::new(),
            economic_goals: BTreeMap::new(),
            assigned_tasks: BTreeMap::new(),
            shelters: Vec::new(),
            deliveries: Vec::new(),
            observers: Vec::new(),
        }
    }
}
impl StrategicRuntime {
    pub fn economic_task_owner(&self, id: TaskId) -> Option<AgentId> {
        self.assigned_tasks.get(&id).copied()
    }
    pub fn set_observers(&mut self, volumes: &[ObservationVolume]) -> Result<(), StrategicError> {
        if volumes.iter().any(|v| !v.valid()) {
            return Err(StrategicError::Invalid);
        }
        self.observers = volumes.to_vec();
        Ok(())
    }
    pub fn drain_deliveries(&mut self) -> Vec<EventDelivery> {
        std::mem::take(&mut self.deliveries)
    }
    pub fn economic_goal(&self, kind: EconomicTaskKind) -> Option<AssetUid> {
        self.economic_goals.get(&kind).copied()
    }
    pub fn configure(
        &mut self,
        def: StrategicDefinition,
        registry: &mut AgentRegistry,
        navigation: &NavigationGraph,
        cognition: &CognitionRuntime,
        now: SimulationTick,
    ) -> Result<(), StrategicError> {
        for faction in def.factions {
            self.factions.define(faction)?;
        }
        for standing in def.standing {
            self.factions
                .set_standing(standing.a, standing.b, standing.score)?;
        }
        for member in def.faction_members {
            if self.factions.policy(member.faction).is_none() {
                return Err(StrategicError::Unknown);
            }
            let r = registry
                .get(member.agent)
                .cloned()
                .ok_or(StrategicError::Unknown)?;
            registry.set_membership(member.agent, r.revision, Some(member.faction), r.squad)?;
        }
        for squad in def.squads {
            if squad
                .faction
                .is_some_and(|id| self.factions.policy(id).is_none())
            {
                return Err(StrategicError::Unknown);
            }
            self.squads.create(squad, registry)?;
        }
        for territory in def.territories {
            if navigation.region(territory.definition.region).is_none() {
                return Err(StrategicError::Unknown);
            }
            if territory
                .owner
                .is_some_and(|f| self.factions.policy(f).is_none())
            {
                return Err(StrategicError::Unknown);
            }
            self.territories.define(territory)?;
        }
        for market in def.markets {
            if navigation.region(market.region).is_none() {
                return Err(StrategicError::Unknown);
            }
            self.economy.define_market(market)?;
        }
        for route in def.supply_routes {
            self.economy.define_route(route)?;
        }
        for recipe in def.processing {
            self.economy.define_recipe(recipe)?;
        }
        self.economic_goals = def.economic_goals;
        for shelter in def.shelters {
            if !shelter.valid()
                || navigation.region(shelter.region).is_none()
                || !cognition.terrains.get(shelter.terrain).is_some_and(|t| {
                    t.region == shelter.region && t.jobs.iter().any(|j| j.id == shelter.job)
                })
            {
                return Err(StrategicError::Invalid);
            }
            self.shelters.push(shelter);
        }
        for item in def.item_catalog {
            self.trade.define(item)?;
        }
        for wallet in def.wallets {
            self.trade
                .set_wallet(wallet.agent, wallet.currency, registry)?;
            if let Some(cap) = wallet.capacity_weight {
                self.trade.set_capacity(wallet.agent, cap, registry)?;
            }
        }
        for population in def.populations {
            if navigation.region(population.rule.region).is_none() {
                return Err(StrategicError::Unknown);
            }
            self.population.define(population)?;
        }
        for (archetype, profile) in def.combat_profiles {
            if !profile.valid() {
                return Err(StrategicError::Invalid);
            }
            self.combat_profiles.insert(archetype, profile);
        }
        for subscriber in def.subscriptions {
            self.events.subscribe(subscriber)?;
        }
        for event in def.events {
            if event.scheduled < now {
                return Err(StrategicError::Invalid);
            }
            self.events.publish(event)?;
        }
        for id in def.protected_agents {
            if registry.get(id).is_none() {
                return Err(StrategicError::Unknown);
            }
            self.population.protect(id, true);
        }
        self.automatic_combat = def.automatic_combat;
        Ok(())
    }
    pub fn checkpoint(&self) -> StrategicCheckpoint {
        StrategicCheckpoint {
            squads: self.squads.checkpoint(),
            factions: self.factions.checkpoint(),
            combat: self.combat.checkpoint(),
            territories: self.territories.checkpoint(),
            trade: self.trade.checkpoint(),
            economy: self.economy.checkpoint(),
            population: self.population.checkpoint(),
            events: self.events.checkpoint(),
            combat_profiles: self.combat_profiles.clone(),
            automatic_combat: self.automatic_combat,
            hazards: self.hazards.clone(),
            economic_goals: self.economic_goals.clone(),
            assigned_tasks: self.assigned_tasks.clone(),
            shelters: self.shelters.clone(),
        }
    }
    pub fn restore(
        saved: StrategicCheckpoint,
        registry: &AgentRegistry,
        now: SimulationTick,
    ) -> Result<Self, StrategicError> {
        let mut runtime = Self::default();
        runtime.squads = SquadSystem::restore(saved.squads, registry)?;
        runtime.factions = FactionSystem::restore(saved.factions)?;
        runtime.combat = CombatSystem::restore(saved.combat, now, registry)?;
        runtime.territories = TerritorySystem::restore(saved.territories, now)?;
        runtime.trade = TradeSystem::restore(saved.trade, registry, now)?;
        runtime.economy = EconomySystem::restore(saved.economy, now)?;
        runtime.population = PopulationSystem::restore(saved.population, registry, now)?;
        runtime.events = WorldEvents::restore(saved.events, now)?;
        if saved.combat_profiles.values().any(|p| !p.valid()) {
            return Err(StrategicError::Invalid);
        }
        runtime.combat_profiles = saved.combat_profiles;
        if saved
            .hazards
            .values()
            .any(|(s, t)| !s.is_finite() || !(0.0..=1.0).contains(s) || *t < now)
        {
            return Err(StrategicError::Invalid);
        }
        runtime.hazards = saved.hazards;
        runtime.economic_goals = saved.economic_goals;
        runtime.shelters = saved.shelters;
        if runtime.shelters.iter().any(|s| !s.valid())
            || saved.assigned_tasks.iter().any(|(task, id)| {
                !runtime.economy.tasks().any(|t| t.id == *task)
                    || !registry
                        .get(*id)
                        .is_some_and(|r| r.is_alive() && r.task == Some(*task))
            })
        {
            return Err(StrategicError::Invalid);
        }
        runtime.assigned_tasks = saved.assigned_tasks;
        runtime.automatic_combat = saved.automatic_combat;
        Ok(runtime)
    }
    pub fn trade(
        &mut self,
        terms: TradeTerms,
        now: SimulationTick,
        registry: &mut AgentRegistry,
    ) -> Result<TradeReceipt, StrategicError> {
        let from = registry.get(terms.from).ok_or(StrategicError::Unknown)?;
        let to = registry.get(terms.to).ok_or(StrategicError::Unknown)?;
        if !self.factions.can_trade(from.faction, to.faction) {
            return Err(StrategicError::Invalid);
        }
        if from.region != to.region {
            return Err(StrategicError::Invalid);
        }
        let source = (terms.from, terms.to, from.region);
        let receipt = self.trade.exchange(terms, now, registry)?;
        for (old, _, quantity) in &receipt.transferred {
            if let Some(item) = registry
                .get(receipt.to)
                .and_then(|r| r.inventory.iter().find(|i| i.id == *old).map(|i| i.asset))
                .or_else(|| {
                    registry
                        .get(receipt.from)
                        .and_then(|r| r.inventory.iter().find(|i| i.id == *old).map(|i| i.asset))
                })
            {
                let _ = self.events.emit(
                    old.get(),
                    now,
                    64,
                    EventScope {
                        region: Some(source.2),
                        agent: Some(receipt.to),
                        faction: None,
                    },
                    WorldEventKind::Trade {
                        seller: source.0,
                        buyer: source.1,
                        item,
                        quantity: *quantity,
                    },
                    0,
                    false,
                );
            }
        }
        Ok(receipt)
    }
    fn auto_engage(
        &mut self,
        now: SimulationTick,
        seed: u64,
        registry: &AgentRegistry,
        knowledge: &mut KnowledgeSystem,
        quests: &QuestSystem,
        max_new: usize,
    ) {
        if !self.automatic_combat {
            return;
        }
        // 60 m broadphase: candidates from the current and eight neighboring
        // cells. This removes the quadratic all-pairs scan at 10k+ agents.
        // Cell iteration and AgentId tie-breaks are stable across worker counts.
        const CELL: f32 = 60.0;
        let mut cells = BTreeMap::<(RegionId, i32, i32), Vec<AgentId>>::new();
        let mut eligible = Vec::new();
        for r in registry.records().filter(|r| {
            r.life() == LifeState::Unmaterialized
                && self.combat_profiles.contains_key(&r.archetype)
                && r.position.iter().all(|v| v.is_finite())
        }) {
            let cell = (
                r.region,
                (r.position[0] / CELL).floor() as i32,
                (r.position[2] / CELL).floor() as i32,
            );
            cells.entry(cell).or_default().push(r.id);
            eligible.push((r.id, cell));
        }
        let mut started = 0;
        for (a, (region, x, z)) in eligible {
            if started >= max_new {
                break;
            }
            if self.combat.active_for(a).is_some() {
                continue;
            }
            let mut candidates = Vec::new();
            for dx in -1..=1 {
                for dz in -1..=1 {
                    if let Some(neighbors) =
                        cells.get(&(region, x.saturating_add(dx), z.saturating_add(dz)))
                    {
                        candidates.extend(neighbors.iter().copied().filter(|b| *b > a));
                    }
                }
            }
            candidates.sort_unstable();
            for b in candidates {
                if self.combat.active_for(b).is_some() {
                    continue;
                }
                let ar = registry.get(a).expect("eligible");
                let br = registry.get(b).expect("eligible");
                if !self.factions.hostile(ar.faction, br.faction)
                    || quests.forbids_combat(a, now)
                    || quests.forbids_combat(b, now)
                {
                    continue;
                }
                let Some(pa) = self.combat_profiles.get(&ar.archetype).cloned() else {
                    continue;
                };
                let Some(pb) = self.combat_profiles.get(&br.archetype).cloned() else {
                    continue;
                };
                let distance = (0..3)
                    .map(|axis| (ar.position[axis] - br.position[axis]).powi(2))
                    .sum::<f32>()
                    .sqrt();
                if distance > pa.range.max(pb.range).min(60.0) {
                    continue;
                }
                if knowledge.remembered(a, b, now, 120).is_none()
                    && knowledge.remembered(b, a, now, 120).is_none()
                {
                    let probability = (1.0 - distance / 60.0).clamp(0.0, 1.0) * 0.25;
                    let fact = KnownTarget {
                        target: b,
                        region: br.region,
                        last_position: br.position,
                        observed: now,
                        confidence: 0.65,
                        source: EvidenceSource::WorldEvent,
                    };
                    let _ = knowledge.witnessed_event(a, fact, probability, seed);
                }
                if self
                    .combat
                    .begin(
                        a,
                        b,
                        pa,
                        pb,
                        10,
                        now,
                        seed,
                        registry,
                        &self.factions,
                        knowledge,
                        120,
                    )
                    .is_ok()
                {
                    started += 1;
                    break;
                }
            }
        }
    }
    fn emit(
        &mut self,
        key: u64,
        now: SimulationTick,
        scope: EventScope,
        event: WorldEventKind,
        critical: bool,
    ) -> Result<(), StrategicError> {
        let scoped_key = key.wrapping_mul(0x9e3779b97f4a7c15) ^ event.class() as u64;
        self.events
            .emit(scoped_key.max(1), now, 120, scope, event, 0, critical)?;
        Ok(())
    }
    /// Advances both regional and individual strategy after a committed A-Life
    /// tick. Failed delivery is observable; no implicit entity materialization.
    pub fn tick(
        &mut self,
        now: SimulationTick,
        quantum: u64,
        seed: u64,
        registry: &mut AgentRegistry,
        cognition: &mut CognitionRuntime,
        navigation: &mut NavigationGraph,
        quests: &QuestSystem,
        max_work: usize,
    ) -> Result<StrategicTick, StrategicError> {
        let mut out = StrategicTick::default();
        if max_work == 0 {
            return Ok(out);
        }
        self.trade.expire(now, registry);
        let expired: Vec<_> = self
            .hazards
            .iter()
            .filter(|(_, (_, until))| *until <= now)
            .map(|(region, _)| *region)
            .collect();
        self.hazards.retain(|_, (_, until)| *until > now);
        for region in expired {
            for id in registry.by_region(region) {
                cognition.set_threat(id, 0.0, now);
            }
        }
        for event in self.events.due(now, max_work) {
            // Scope and semantic events wake persistent agents even when
            // their physical region has been unloaded.
            let waking: Vec<_> = if let Some(agent) = event.scope.agent {
                vec![agent]
            } else if let Some(faction) = event.scope.faction {
                registry
                    .by_faction(faction)
                    .filter(|id| {
                        event
                            .scope
                            .region
                            .is_none_or(|r| registry.get(*id).is_some_and(|a| a.region == r))
                    })
                    .collect()
            } else if let Some(region) = event.scope.region {
                registry.by_region(region).collect()
            } else {
                registry
                    .records()
                    .filter(|r| r.is_alive())
                    .map(|r| r.id)
                    .collect()
            };
            for id in waking {
                cognition.wake(id, now);
            }
            let listeners = self.events.recipients(&event);
            for listener in listeners {
                self.deliveries.push(EventDelivery {
                    listener,
                    event: event.clone(),
                });
            }
            match &event.kind {
                WorldEventKind::Hazard {
                    region,
                    intensity,
                    duration,
                } => {
                    self.hazards.insert(
                        *region,
                        (
                            *intensity,
                            SimulationTick::new(now.get().saturating_add(*duration)),
                        ),
                    );
                    let affected: Vec<_> = registry.by_region(*region).collect();
                    for id in affected {
                        let cancelled_task =
                            cognition.active_action(id).and_then(|ticket| ticket.task);
                        cognition.cancel_with_registry(registry, id, now);
                        cognition.set_threat(id, *intensity, now);
                        if let Some(record) = registry.get(id).cloned() {
                            if cancelled_task.is_some() && record.task == cancelled_task {
                                let _ = registry.set_task(id, record.revision, None);
                            }
                        }
                        let Some(agent) = registry.get(id).cloned() else {
                            continue;
                        };
                        if agent.task.is_some() {
                            continue;
                        }
                        let Some(shelter) = self.shelters.iter().find(|rule| {
                            rule.region == *region && *intensity >= rule.minimum_threat
                        }) else {
                            continue;
                        };
                        if quests.terrain_reserved(shelter.terrain, shelter.job, id, now) {
                            continue;
                        }
                        if let Ok(lease) = cognition.terrains.claim(
                            &agent,
                            shelter.terrain,
                            shelter.job,
                            now,
                            shelter.ttl_ticks,
                            *intensity,
                        ) {
                            if registry
                                .set_task(id, agent.revision, Some(shelter.job))
                                .is_ok()
                            {
                                if let Some(goal) = shelter.goal {
                                    cognition.request_goal(id, goal, now);
                                }
                            } else {
                                let _ = cognition.terrains.release(lease);
                            }
                        }
                    }
                }
                WorldEventKind::PortalState { portal, open } => {
                    navigation.set_open(*portal, *open)?;
                }
                WorldEventKind::Rumor {
                    observer,
                    target,
                    confidence,
                } => {
                    if let Some(recipient) = event.scope.agent {
                        cognition.knowledge.share(
                            *observer,
                            recipient,
                            *target,
                            now,
                            300,
                            *confidence,
                            EvidenceSource::Rumor,
                        );
                    }
                }
                WorldEventKind::Attack { attacker, defender } => {
                    if let (Some(a), Some(b)) = (registry.get(*attacker), registry.get(*defender)) {
                        if let (Some(pa), Some(pb)) = (
                            self.combat_profiles.get(&a.archetype),
                            self.combat_profiles.get(&b.archetype),
                        ) {
                            if quests.forbids_combat(*attacker, now)
                                || quests.forbids_combat(*defender, now)
                            {
                                continue;
                            }
                            let _ = self.combat.begin(
                                *attacker,
                                *defender,
                                pa.clone(),
                                pb.clone(),
                                10,
                                now,
                                seed,
                                registry,
                                &self.factions,
                                &cognition.knowledge,
                                120,
                            );
                        }
                    }
                }
                _ => {}
            }
            out.events.push(event);
        }
        self.squads.reconcile(registry);
        let protected: Vec<_> = self
            .combat
            .engagements()
            .filter(|e| quests.forbids_combat(e.a, now) || quests.forbids_combat(e.b, now))
            .map(|e| e.id)
            .collect();
        for engagement in protected {
            self.combat.stop(engagement);
        }
        self.auto_engage(
            now,
            seed,
            registry,
            &mut cognition.knowledge,
            quests,
            max_work / 4 + 1,
        );
        let reports = self.combat.advance(now, registry, &self.factions, max_work);
        for report in &reports {
            for id in &report.dead {
                let region = registry.get(*id).map(|r| r.region);
                self.emit(
                    id.get(),
                    now,
                    EventScope {
                        region,
                        faction: None,
                        agent: Some(*id),
                    },
                    WorldEventKind::Death { agent: *id },
                    true,
                )?;
                out.deaths.push(*id);
                cognition.cancel_with_registry(registry, *id, now);
            }
        }
        out.combat = reports;
        let economy = self.economy.tick(now, navigation, max_work / 2 + 1)?;
        for shortage in &economy {
            self.emit(
                shortage.id.get(),
                now,
                EventScope {
                    region: Some(shortage.region),
                    faction: None,
                    agent: None,
                },
                WorldEventKind::Supply {
                    region: shortage.region,
                    item: shortage.item,
                    shortage: shortage.missing,
                },
                false,
            )?;
        }
        out.shortages = economy;
        // Assign data-driven purchase/delivery/escort/search goals only to
        // idle agents. A task is retained until resolved or the agent dies.
        let active_tasks: BTreeSet<_> = self.economy.tasks().map(|t| t.id).collect();
        let stale: Vec<_> = self
            .assigned_tasks
            .iter()
            .filter(|(task, id)| {
                !active_tasks.contains(*task) || !registry.get(**id).is_some_and(|r| r.is_alive())
            })
            .map(|(task, id)| (*task, *id))
            .collect();
        for (task, agent) in stale {
            self.assigned_tasks.remove(&task);
            if let Some(r) = registry
                .get(agent)
                .cloned()
                .filter(|r| r.is_alive() && r.task == Some(task))
            {
                let _ = registry.set_task(agent, r.revision, None);
            }
            cognition.clear_requested_goal(agent, now);
        }
        let tasks: Vec<_> = self.economy.tasks().cloned().collect();
        for task in tasks.into_iter().take(max_work) {
            if self.assigned_tasks.contains_key(&task.id) {
                continue;
            }
            let Some(goal) = self.economic_goals.get(&task.kind).copied() else {
                continue;
            };
            let candidates: Vec<_> = registry.by_region(task.region).collect();
            for id in candidates {
                let Some(record) = registry
                    .get(id)
                    .cloned()
                    .filter(|r| r.is_alive() && r.task.is_none())
                else {
                    continue;
                };
                if !cognition
                    .programs(record.archetype)
                    .is_some_and(|programs| programs.iter().any(|p| p.goal.id == goal))
                {
                    continue;
                }
                if registry
                    .set_task(id, record.revision, Some(task.id))
                    .is_ok()
                {
                    cognition.request_goal(id, goal, now);
                    self.assigned_tasks.insert(task.id, id);
                    break;
                }
            }
        }
        let territories =
            self.territories
                .tick(now, registry, &self.factions, &self.economy, max_work);
        for change in &territories {
            self.emit(
                change.region.get(),
                now,
                EventScope {
                    region: Some(change.region),
                    faction: change.current,
                    agent: None,
                },
                WorldEventKind::Territory {
                    region: change.region,
                    owner: change.current,
                },
                true,
            )?;
        }
        out.territories = territories;
        let day_ticks = (86_400_000_000u64 / quantum.max(1)).max(1);
        let births = self.population.tick(
            now,
            day_ticks,
            seed,
            max_work / 2 + 1,
            registry,
            &mut self.economy,
            |region, point| {
                self.observers
                    .iter()
                    .any(|volume| volume.contains(region, point))
            },
            |agent| quests.protects(agent, now),
        );
        for birth in &births {
            self.emit(
                birth.agent.get(),
                now,
                EventScope {
                    region: Some(birth.region),
                    faction: None,
                    agent: Some(birth.agent),
                },
                WorldEventKind::Population {
                    region: birth.region,
                    archetype: birth.archetype,
                    count: if birth.born { 1 } else { -1 },
                },
                false,
            )?;
            if birth.born {
                out.spawned.push(birth.agent);
            } else {
                out.deaths.push(birth.agent);
                cognition.cancel_with_registry(registry, birth.agent, now);
            }
        }
        out.population = births;
        Ok(out)
    }
}
