use crate::{
    AgentHandoffState, AgentId, AgentIntent, AgentRecord, AssetUid, ClaimKey, FactionId,
    InventoryItem, ItemInstanceId, LifeState, LootRecord, RegionId, SquadId, TaskId,
    TransitionToken,
};
use graphon_simulation::{
    EntityRegistryError, LifecycleError, PersistentLife, RepresentationPhase,
};
use graphon_simulation::{ManagedEntityError, SimulationEntityKind, SimulationProfile};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegistryError {
    DuplicateId,
    MissingAgent,
    InvalidRecord,
    InvalidReference,
    InvalidLifecycle,
    StaleRevision,
    StaleTransition,
    ClaimOccupied,
    Exhausted,
    InvalidCheckpoint,
}

impl std::fmt::Display for RegistryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "A-Life registry: {self:?}")
    }
}
impl std::error::Error for RegistryError {}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegistryCheckpoint {
    pub version: u32,
    pub next_id: u64,
    pub agents: Vec<AgentRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub objects: Vec<SimulationObjectRecord>,
    #[serde(default)]
    pub loot: Vec<LootRecord>,
}

use graphon_simulation::{SceneEntityError, SimulationEntityStore};
pub use graphon_simulation::{
    SimulationObjectRecord, SimulationObjectRegistration, SimulationObjectState,
};

impl From<SceneEntityError> for RegistryError {
    fn from(error: SceneEntityError) -> Self {
        match error {
            SceneEntityError::DuplicateId => Self::DuplicateId,
            SceneEntityError::MissingEntity => Self::MissingAgent,
            SceneEntityError::InvalidRecord => Self::InvalidRecord,
            SceneEntityError::InvalidReference => Self::InvalidReference,
            SceneEntityError::InvalidLifecycle => Self::InvalidLifecycle,
            SceneEntityError::InvalidCheckpoint => Self::InvalidCheckpoint,
            SceneEntityError::Exhausted => Self::Exhausted,
            SceneEntityError::Managed(error) => error.into(),
        }
    }
}

type Index<K> = BTreeMap<K, BTreeSet<AgentId>>;

fn add<K: Ord>(index: &mut Index<K>, key: K, id: AgentId) {
    index.entry(key).or_default().insert(id);
}

fn remove<K: Ord + Copy>(index: &mut Index<K>, key: K, id: AgentId) {
    if let Some(ids) = index.get_mut(&key) {
        ids.remove(&id);
        if ids.is_empty() {
            index.remove(&key);
        }
    }
}

/// Owner-thread state. Persistent identities are never recycled, including
/// removed records. Derived indices are rebuilt rather than trusted on load.
#[derive(Clone, Debug)]
pub struct AgentRegistry {
    entities: SimulationEntityStore<AgentRecord>,
    agent_count: usize,
    regions: Index<RegionId>,
    channel_preferences: BTreeSet<AgentId>,
    factions: Index<FactionId>,
    squads: Index<SquadId>,
    targets: Index<AgentId>,
    claims: BTreeMap<ClaimKey, AgentId>,
    dirty: BTreeSet<AgentId>,
    /// Records that changed since the last immutable evaluation snapshot.
    /// Kept separate from `dirty` because World/LivingWorld consumes that set
    /// independently after commit.
    snapshot_dirty: BTreeSet<AgentId>,
    items: BTreeMap<ItemInstanceId, AgentId>,
    loot: BTreeMap<AgentId, LootRecord>,
    loot_items: BTreeMap<ItemInstanceId, AgentId>,
}

impl Default for AgentRegistry {
    fn default() -> Self {
        Self {
            entities: SimulationEntityStore::default(),
            agent_count: 0,
            regions: BTreeMap::new(),
            channel_preferences: BTreeSet::new(),
            factions: BTreeMap::new(),
            squads: BTreeMap::new(),
            targets: BTreeMap::new(),
            claims: BTreeMap::new(),
            dirty: BTreeSet::new(),
            snapshot_dirty: BTreeSet::new(),
            items: BTreeMap::new(),
            loot: BTreeMap::new(),
            loot_items: BTreeMap::new(),
        }
    }
}

impl AgentRegistry {
    pub fn get(&self, id: AgentId) -> Option<&AgentRecord> {
        self.entities.domain(id)
    }

    pub(crate) fn take_dirty(&mut self) -> BTreeSet<AgentId> {
        std::mem::take(&mut self.dirty)
    }

    /// Synchronize a canonical, sorted immutable snapshot without cloning the
    /// complete registry on every decision tick. Records are tombstoned rather
    /// than erased, so incremental replacement/insertion is sufficient.
    ///
    /// `force_full` is used when an evaluator retained the previous Arc and
    /// the runtime had to allocate a fresh snapshot buffer.
    pub(crate) fn sync_snapshot_records(
        &mut self,
        records: &mut Vec<AgentRecord>,
        force_full: bool,
    ) -> usize {
        let changed = std::mem::take(&mut self.snapshot_dirty);
        if force_full || (records.is_empty() && self.agent_count != 0) {
            records.clear();
            records.extend(self.records().cloned());
            return records.len();
        }

        // Batch growth of the registry can insert thousands of new IDs.
        // Repeated Vec::insert performs O(dirty * N) shifts; use a stable
        // linear merge when the dirty fraction is large enough.
        if changed.len() >= 64 && changed.len() > records.len() / 8 {
            let old = std::mem::take(records);
            let mut previous = old.into_iter().peekable();
            let mut merged = Vec::with_capacity(self.agent_count);
            let mut copied = 0usize;
            for (id, actual) in self.entities.domain_records() {
                while previous.peek().is_some_and(|p| p.id < *id) {
                    previous.next();
                }
                let cached = if previous.peek().is_some_and(|p| p.id == *id) {
                    previous.next()
                } else {
                    None
                };
                if changed.contains(id) || cached.is_none() {
                    merged.push(actual.clone());
                    copied += 1;
                } else {
                    merged.push(cached.expect("cached record"));
                }
            }
            *records = merged;
            return copied;
        }
        let mut copied = 0usize;
        for id in changed {
            let Some(record) = self.entities.domain(id) else {
                continue;
            };
            match records.binary_search_by_key(&id, |r| r.id) {
                Ok(index) => records[index] = record.clone(),
                Err(index) => records.insert(index, record.clone()),
            }
            copied += 1;
        }

        // Defensive recovery if a future registry operation introduces a
        // physical erase without teaching the incremental snapshot path.
        if records.len() != self.agent_count {
            records.clear();
            records.extend(self.records().cloned());
            return records.len();
        }
        copied
    }

    pub fn records(&self) -> impl Iterator<Item = &AgentRecord> {
        self.entities.domain_records().map(|(_, record)| record)
    }

    pub fn len(&self) -> usize {
        self.agent_count
    }

    pub fn is_empty(&self) -> bool {
        self.agent_count == 0
    }

    /// All persistent records share the allocator. NPC-specific indices and
    /// scheduler APIs deliberately continue to expose only NPCs.
    pub fn entity_count(&self) -> usize {
        self.entities.len()
    }
    pub fn objects(&self) -> impl Iterator<Item = &SimulationObjectRecord> {
        self.entities.objects()
    }
    pub fn object(&self, id: AgentId) -> Option<&SimulationObjectRecord> {
        self.entities.object(id)
    }
    pub fn object_for_node(&self, node_uid: u64) -> Option<AgentId> {
        self.entities.object_for_node(node_uid)
    }
    pub fn validate_object_registrations(
        &self,
        registrations: &[SimulationObjectRegistration],
    ) -> Result<(), RegistryError> {
        self.entities
            .validate_object_registrations(registrations)
            .map_err(Into::into)
    }
    pub fn register_resident_objects(
        &mut self,
        registrations: Vec<SimulationObjectRegistration>,
    ) -> Result<Vec<AgentId>, RegistryError> {
        self.entities
            .register_resident_objects(registrations)
            .map_err(Into::into)
    }
    pub fn register_object(
        &mut self,
        kind: SimulationEntityKind,
        profile: SimulationProfile,
        state: SimulationObjectState,
    ) -> Result<AgentId, RegistryError> {
        self.entities
            .register_object(kind, profile, state)
            .map_err(Into::into)
    }
    pub fn validate_object_residency(
        &self,
        id: AgentId,
        resident: bool,
        transform: [f32; 16],
    ) -> Result<(), RegistryError> {
        self.entities
            .validate_object_residency(id, resident, transform)
            .map_err(Into::into)
    }
    pub fn confirm_object_residency(
        &mut self,
        id: AgentId,
        resident: bool,
        transform: [f32; 16],
    ) -> Result<(), RegistryError> {
        self.entities
            .confirm_object_residency(id, resident, transform)
            .map_err(Into::into)
    }
    pub fn validate_object_relocations(
        &self,
        from: RegionId,
        to: RegionId,
        updates: &[(AgentId, u64, [f32; 16])],
    ) -> Result<(), RegistryError> {
        self.entities
            .validate_object_relocations(from, to, updates)
            .map_err(Into::into)
    }
    pub fn relocate_objects(
        &mut self,
        from: RegionId,
        to: RegionId,
        updates: &[(AgentId, u64, [f32; 16])],
    ) -> Result<(), RegistryError> {
        self.entities
            .relocate_objects(from, to, updates)
            .map_err(Into::into)
    }
    pub fn destroy_object(&mut self, id: AgentId) -> Result<(), RegistryError> {
        self.entities.destroy_object(id).map_err(Into::into)
    }
    pub fn channel_preferred(&self) -> impl Iterator<Item = AgentId> + '_ {
        self.channel_preferences.iter().copied()
    }
    pub fn by_region(&self, id: RegionId) -> impl Iterator<Item = AgentId> + '_ {
        self.regions.get(&id).into_iter().flatten().copied()
    }

    pub fn by_faction(&self, id: FactionId) -> impl Iterator<Item = AgentId> + '_ {
        self.factions.get(&id).into_iter().flatten().copied()
    }

    pub fn by_squad(&self, id: SquadId) -> impl Iterator<Item = AgentId> + '_ {
        self.squads.get(&id).into_iter().flatten().copied()
    }

    pub fn item_owner(&self, id: ItemInstanceId) -> Option<AgentId> {
        self.items.get(&id).copied()
    }

    pub fn loot(&self, source: AgentId) -> Option<&LootRecord> {
        self.loot.get(&source)
    }
    pub fn loot_records(&self) -> impl Iterator<Item = &LootRecord> {
        self.loot.values()
    }
    pub fn loot_owner(&self, item: ItemInstanceId) -> Option<AgentId> {
        self.loot_items.get(&item).copied()
    }
    fn insert_loot(&mut self, loot: LootRecord) -> Result<(), RegistryError> {
        if self.loot.contains_key(&loot.source)
            || !self.get(loot.source).is_some_and(|r| !r.is_alive())
            || loot.position.iter().any(|v| !v.is_finite())
        {
            return Err(RegistryError::InvalidCheckpoint);
        }
        let mut ids = BTreeSet::new();
        if loot.items.iter().any(|i| {
            i.quantity == 0
                || !ids.insert(i.id)
                || self.items.contains_key(&i.id)
                || self.loot_items.contains_key(&i.id)
        }) {
            return Err(RegistryError::InvalidReference);
        }
        for i in &loot.items {
            self.loot_items.insert(i.id, loot.source);
        }
        self.loot.insert(loot.source, loot);
        Ok(())
    }
    /// Owner-thread transfer: both revisions, item uniqueness and proximity
    /// are checked before either inventory becomes externally observable.
    pub fn take_loot_item(
        &mut self,
        source: AgentId,
        loot_revision: u64,
        item: ItemInstanceId,
        recipient: AgentId,
        recipient_revision: u64,
    ) -> Result<(), RegistryError> {
        self.require_revision(recipient, recipient_revision)?;
        let agent = self.get(recipient).ok_or(RegistryError::MissingAgent)?;
        let loot = self
            .loot
            .get(&source)
            .ok_or(RegistryError::InvalidReference)?;
        if loot.revision != loot_revision {
            return Err(RegistryError::StaleRevision);
        }
        if agent.region != loot.region
            || agent
                .position
                .iter()
                .zip(loot.position)
                .map(|(a, b)| (f64::from(*a) - f64::from(b)).powi(2))
                .sum::<f64>()
                > 4.
        {
            return Err(RegistryError::InvalidReference);
        }
        let next = loot
            .revision
            .checked_add(1)
            .ok_or(RegistryError::Exhausted)?;
        let value = loot
            .items
            .iter()
            .find(|i| i.id == item)
            .cloned()
            .ok_or(RegistryError::InvalidReference)?;
        let mut inventory = agent.inventory.clone();
        inventory.push(value);
        if self.loot_items.remove(&item) != Some(source) {
            return Err(RegistryError::InvalidReference);
        }
        if let Err(e) = self.set_inventory(recipient, recipient_revision, inventory) {
            self.loot_items.insert(item, source);
            return Err(e);
        }
        let loot = self.loot.get_mut(&source).unwrap();
        loot.items.retain(|i| i.id != item);
        loot.revision = next;
        Ok(())
    }
    pub fn claim_owner(&self, key: ClaimKey) -> Option<AgentId> {
        self.claims.get(&key).copied()
    }

    pub fn spawn(
        &mut self,
        archetype: AssetUid,
        region: RegionId,
        max_health: f32,
    ) -> Result<AgentId, RegistryError> {
        let id = self.entities.allocate_id()?;
        self.register(AgentRecord::new(id, archetype, region, max_health))?;
        Ok(id)
    }

    /// Register authored identities as well as automatically allocated ones.
    /// The maximum ID is reserved for the exhausted allocator cursor.
    pub fn register(&mut self, agent: AgentRecord) -> Result<(), RegistryError> {
        if self.entities.contains_key(&agent.id) {
            return Err(RegistryError::DuplicateId);
        }
        if agent.life() != LifeState::Unmaterialized || agent.revision != 0 || agent.generation != 0
        {
            return Err(RegistryError::InvalidLifecycle);
        }
        agent
            .id
            .get()
            .checked_add(1)
            .ok_or(RegistryError::Exhausted)?;
        Self::validate_record(&agent)?;
        self.validate_links(&agent)?;
        self.index(&agent);
        self.dirty.insert(agent.id);
        self.snapshot_dirty.insert(agent.id);
        self.entities
            .register_domain(agent)
            .expect("prevalidated registration");
        self.agent_count += 1;
        Ok(())
    }

    pub fn checkpoint(&self) -> RegistryCheckpoint {
        RegistryCheckpoint {
            version: if self.entities.len() == self.agent_count {
                1
            } else {
                2
            },
            next_id: self.entities.next_id(),
            agents: self.records().cloned().collect(),
            objects: self.objects().cloned().collect(),
            loot: self.loot_records().cloned().collect(),
        }
    }

    pub fn restore(state: RegistryCheckpoint) -> Result<Self, RegistryError> {
        if !matches!(state.version, 1 | 2)
            || state.next_id == 0
            || (state.version == 1 && !state.objects.is_empty())
        {
            return Err(RegistryError::InvalidCheckpoint);
        }
        for record in &state.agents {
            Self::validate_record(record)?;
        }
        let agent_count = state.agents.len();
        let entities = SimulationEntityStore::restore(state.next_id, state.agents, state.objects)?;
        let mut registry = Self {
            entities,
            agent_count,
            ..Self::default()
        };
        // All IDs now exist, so forward references are valid.
        // Rebuild derived indices in canonical ID order.
        let ids: Vec<_> = registry.records().map(|a| a.id).collect();
        for id in ids {
            let record = registry.get(id).expect("existing agent").clone();
            registry.validate_links(&record)?;
            registry.index(&record);
            registry.dirty.insert(id);
            registry.snapshot_dirty.insert(id);
        }
        // Older checkpoints stored the dead inventory on the tombstone.
        // Migrate it once to independent loot; no physical corpse is needed.
        let legacy: Vec<_> = registry
            .records()
            .filter(|r| r.life() == LifeState::Dead && !r.inventory.is_empty())
            .map(|r| r.id)
            .collect();
        for id in legacy {
            let mut record = registry.get(id).expect("existing agent").clone();
            let items = std::mem::take(&mut record.inventory);
            let loot = LootRecord {
                source: id,
                region: record.region,
                position: record.position,
                items,
                revision: 0,
            };
            registry
                .entities
                .replace_domain(record)
                .expect("existing tombstone");
            for item in &loot.items {
                registry.items.remove(&item.id);
            }
            registry.insert_loot(loot)?;
        }
        for loot in state.loot {
            registry.insert_loot(loot)?;
        }
        Ok(registry)
    }

    fn validate_record(record: &AgentRecord) -> Result<(), RegistryError> {
        if !graphon_simulation::valid_inventory(&record.inventory)
            || graphon_simulation::HealthState::new(record.health, record.max_health).is_none()
            || record.position.iter().any(|v| !v.is_finite())
            || record.is_alive() != (record.health > 0.0)
            || (!record.is_alive()
                && (record.target.is_some() || record.task.is_some() || record.claim.is_some()))
            || record.generation > record.revision
            || (matches!(
                record.life(),
                LifeState::Activating | LifeState::Active | LifeState::Deactivating
            ) && record.generation == 0)
        {
            return Err(RegistryError::InvalidRecord);
        }
        Ok(())
    }

    fn validate_links(&self, record: &AgentRecord) -> Result<(), RegistryError> {
        if record.inventory.iter().any(|item| {
            self.loot_items.contains_key(&item.id)
                || self.item_owner(item.id).is_some_and(|id| id != record.id)
        }) {
            return Err(RegistryError::InvalidReference);
        }
        if let Some(target) = record.target {
            if target == record.id || !self.get(target).is_some_and(|r| r.is_alive()) {
                return Err(RegistryError::InvalidReference);
            }
        }
        if let Some(claim) = record.claim {
            if self
                .claim_owner(claim)
                .is_some_and(|owner| owner != record.id)
            {
                return Err(RegistryError::ClaimOccupied);
            }
        }
        Ok(())
    }

    fn index(&mut self, record: &AgentRecord) {
        for item in &record.inventory {
            self.items.insert(item.id, record.id);
        }
        if !record.is_alive() {
            return;
        }
        if !record.channel_preferences.is_empty() {
            self.channel_preferences.insert(record.id);
        }
        add(&mut self.regions, record.region, record.id);
        if let Some(id) = record.faction {
            add(&mut self.factions, id, record.id);
        }
        if let Some(id) = record.squad {
            add(&mut self.squads, id, record.id);
        }
        if let Some(id) = record.target {
            add(&mut self.targets, id, record.id);
        }
        if let Some(key) = record.claim {
            self.claims.insert(key, record.id);
        }
    }

    fn unindex(&mut self, record: &AgentRecord) {
        for item in &record.inventory {
            self.items.remove(&item.id);
        }
        if !record.is_alive() {
            return;
        }
        self.channel_preferences.remove(&record.id);
        remove(&mut self.regions, record.region, record.id);
        if let Some(id) = record.faction {
            remove(&mut self.factions, id, record.id);
        }
        if let Some(id) = record.squad {
            remove(&mut self.squads, id, record.id);
        }
        if let Some(id) = record.target {
            remove(&mut self.targets, id, record.id);
        }
        if let Some(key) = record.claim {
            self.claims.remove(&key);
        }
    }

    pub fn require_revision(&self, id: AgentId, revision: u64) -> Result<(), RegistryError> {
        let record = self.get(id).ok_or(RegistryError::MissingAgent)?;
        if record.revision != revision {
            return Err(RegistryError::StaleRevision);
        }
        if !record.is_alive() {
            return Err(RegistryError::InvalidLifecycle);
        }
        Ok(())
    }

    fn update(
        &mut self,
        id: AgentId,
        revision: u64,
        change: impl FnOnce(&mut AgentRecord) -> Result<(), RegistryError>,
    ) -> Result<(), RegistryError> {
        self.require_revision(id, revision)?;
        let old = self.get(id).expect("existing agent").clone();
        let mut new = old.clone();
        change(&mut new)?;
        new.revision = old
            .revision
            .checked_add(1)
            .ok_or(RegistryError::Exhausted)?;
        Self::validate_record(&new)?;
        self.validate_links(&new)?;
        self.unindex(&old);
        self.index(&new);
        self.entities
            .replace_domain(new)
            .expect("prevalidated update");
        self.dirty.insert(id);
        self.snapshot_dirty.insert(id);
        Ok(())
    }

    pub fn set_location(
        &mut self,
        id: AgentId,
        revision: u64,
        region: RegionId,
        position: [f32; 3],
    ) -> Result<(), RegistryError> {
        self.update(id, revision, |r| {
            r.region = region;
            r.position = position;
            Ok(())
        })
    }

    pub fn set_membership(
        &mut self,
        id: AgentId,
        revision: u64,
        faction: Option<FactionId>,
        squad: Option<SquadId>,
    ) -> Result<(), RegistryError> {
        self.update(id, revision, |r| {
            r.faction = faction;
            r.squad = squad;
            Ok(())
        })
    }

    pub fn set_target(
        &mut self,
        id: AgentId,
        revision: u64,
        target: Option<AgentId>,
    ) -> Result<(), RegistryError> {
        self.update(id, revision, |r| {
            r.target = target;
            Ok(())
        })
    }

    pub fn set_task(
        &mut self,
        id: AgentId,
        revision: u64,
        task: Option<TaskId>,
    ) -> Result<(), RegistryError> {
        self.update(id, revision, |r| {
            r.task = task;
            Ok(())
        })
    }

    pub fn set_claim(
        &mut self,
        id: AgentId,
        revision: u64,
        claim: Option<ClaimKey>,
    ) -> Result<(), RegistryError> {
        self.update(id, revision, |r| {
            r.claim = claim;
            Ok(())
        })
    }

    pub fn set_inventory(
        &mut self,
        id: AgentId,
        revision: u64,
        inventory: Vec<InventoryItem>,
    ) -> Result<(), RegistryError> {
        self.update(id, revision, |r| {
            r.inventory = inventory;
            Ok(())
        })
    }

    /// Two-inventory atomic commit. Internal indices are changed only after
    /// both revision and ownership preconditions pass. Minted split-stack
    /// instance IDs must be absent from every registered inventory and loot.
    pub fn replace_two_inventories(
        &mut self,
        a: AgentId,
        a_revision: u64,
        a_inventory: Vec<InventoryItem>,
        b: AgentId,
        b_revision: u64,
        b_inventory: Vec<InventoryItem>,
    ) -> Result<(), RegistryError> {
        if a == b {
            return Err(RegistryError::InvalidReference);
        }
        self.require_revision(a, a_revision)?;
        self.require_revision(b, b_revision)?;
        let old_a = self.get(a).cloned().ok_or(RegistryError::MissingAgent)?;
        let old_b = self.get(b).cloned().ok_or(RegistryError::MissingAgent)?;
        let mut next_a = old_a.clone();
        let mut next_b = old_b.clone();
        next_a.inventory = a_inventory;
        next_b.inventory = b_inventory;
        next_a.revision = old_a
            .revision
            .checked_add(1)
            .ok_or(RegistryError::Exhausted)?;
        next_b.revision = old_b
            .revision
            .checked_add(1)
            .ok_or(RegistryError::Exhausted)?;
        Self::validate_record(&next_a)?;
        Self::validate_record(&next_b)?;
        // Item ownership changes between the two participants are allowed;
        // third-party and loot ownership never is.
        let mut seen = BTreeSet::new();
        for item in next_a.inventory.iter().chain(&next_b.inventory) {
            if !seen.insert(item.id)
                || self.loot_items.contains_key(&item.id)
                || self
                    .items
                    .get(&item.id)
                    .is_some_and(|owner| *owner != a && *owner != b)
            {
                return Err(RegistryError::InvalidReference);
            }
        }
        let mut validation_a = next_a.clone();
        validation_a.inventory.clear();
        let mut validation_b = next_b.clone();
        validation_b.inventory.clear();
        self.validate_links(&validation_a)?;
        self.validate_links(&validation_b)?;
        self.unindex(&old_a);
        self.unindex(&old_b);
        self.index(&next_a);
        self.index(&next_b);
        self.entities
            .replace_domain(next_a)
            .expect("prevalidated inventory");
        self.entities
            .replace_domain(next_b)
            .expect("prevalidated inventory");
        self.dirty.extend([a, b]);
        self.snapshot_dirty.extend([a, b]);
        Ok(())
    }

    pub fn set_intent(
        &mut self,
        id: AgentId,
        revision: u64,
        intent: Option<AgentIntent>,
    ) -> Result<(), RegistryError> {
        self.update(id, revision, |r| {
            r.intent = intent;
            Ok(())
        })
    }

    pub fn begin_intent(
        &mut self,
        id: AgentId,
        revision: u64,
        intent: AgentIntent,
        task: Option<TaskId>,
    ) -> Result<(), RegistryError> {
        self.update(id, revision, |r| {
            r.intent = Some(intent);
            if task.is_some() {
                r.task = task;
            }
            Ok(())
        })
    }
    /// Clear a completed invocation and only its matching task atomically.
    pub fn finish_intent(
        &mut self,
        id: AgentId,
        revision: u64,
        action: AssetUid,
        task: Option<TaskId>,
    ) -> Result<(), RegistryError> {
        self.finish_intent_at(id, revision, action, task, None)
    }
    pub fn finish_intent_at(
        &mut self,
        id: AgentId,
        revision: u64,
        action: AssetUid,
        task: Option<TaskId>,
        position: Option<[f32; 3]>,
    ) -> Result<(), RegistryError> {
        self.update(id, revision, |r| {
            if r.intent.is_none_or(|i| i.action != action) {
                return Err(RegistryError::InvalidReference);
            }
            r.intent = None;
            if task.is_some() && r.task == task {
                r.task = None;
            }
            if let Some(position) = position {
                r.position = position;
            }
            Ok(())
        })
    }
    pub fn validate_online_state(
        &self,
        id: AgentId,
        region: RegionId,
        position: [f32; 3],
        state: &AgentHandoffState,
    ) -> Result<(), RegistryError> {
        let old = self.get(id).ok_or(RegistryError::MissingAgent)?;
        if !old.is_alive() {
            return Err(RegistryError::InvalidLifecycle);
        }
        let mut next = old.clone();
        next.region = region;
        next.position = position;
        next.target = state.target;
        next.task = state.task;
        next.claim = state.claim;
        next.inventory = state.inventory.clone();
        next.intent = state.intent;
        Self::validate_record(&next)?;
        self.validate_links(&next)
    }
    pub fn apply_online_state(
        &mut self,
        id: AgentId,
        revision: u64,
        region: RegionId,
        position: [f32; 3],
        state: AgentHandoffState,
    ) -> Result<(), RegistryError> {
        self.validate_online_state(id, region, position, &state)?;
        self.update(id, revision, |r| {
            r.region = region;
            r.position = position;
            r.target = state.target;
            r.task = state.task;
            r.claim = state.claim;
            r.inventory = state.inventory;
            r.intent = state.intent;
            Ok(())
        })
    }

    pub fn set_health(
        &mut self,
        id: AgentId,
        revision: u64,
        health: f32,
    ) -> Result<(), RegistryError> {
        if health == 0.0 {
            return self.kill(id, revision);
        }
        self.update(id, revision, |r| {
            r.health = health;
            Ok(())
        })
    }

    /// Enter a transition; the caller must confirm or roll it back with the
    /// token. No World entity handles belong in the registry.
    pub fn begin_transition(
        &mut self,
        id: AgentId,
        revision: u64,
        phase: LifeState,
    ) -> Result<TransitionToken, RegistryError> {
        self.update(id, revision, |r| {
            let phase = match phase {
                LifeState::Activating => RepresentationPhase::Attaching,
                LifeState::Deactivating => RepresentationPhase::Detaching,
                _ => return Err(RegistryError::InvalidLifecycle),
            };
            r.header_mut().begin_transition(phase).map_err(Into::into)
        })?;
        Ok(TransitionToken {
            agent: id,
            generation: self.get(id).expect("existing agent").generation,
            phase,
        })
    }

    pub fn finish_transition(
        &mut self,
        token: TransitionToken,
        success: bool,
    ) -> Result<(), RegistryError> {
        let record = self.get(token.agent).ok_or(RegistryError::MissingAgent)?;
        if record.generation != token.generation || record.life() != token.phase {
            return Err(RegistryError::StaleTransition);
        }
        let revision = record.revision;
        let phase = match token.phase {
            LifeState::Activating => RepresentationPhase::Attaching,
            LifeState::Deactivating => RepresentationPhase::Detaching,
            _ => return Err(RegistryError::InvalidLifecycle),
        };
        self.update(token.agent, revision, |r| {
            r.header_mut()
                .finish_transition(token.generation, phase, success)
                .map_err(Into::into)
        })
    }

    pub fn kill(&mut self, id: AgentId, revision: u64) -> Result<(), RegistryError> {
        self.require_revision(id, revision)?;
        self.terminate(id, LifeState::Dead)
    }

    pub fn remove(&mut self, id: AgentId, revision: u64) -> Result<(), RegistryError> {
        let record = self.get(id).ok_or(RegistryError::MissingAgent)?;
        if record.revision != revision {
            return Err(RegistryError::StaleRevision);
        }
        if record.life() == LifeState::Removed {
            return Err(RegistryError::InvalidLifecycle);
        }
        self.terminate(id, LifeState::Removed)
    }

    fn terminate(&mut self, id: AgentId, state: LifeState) -> Result<(), RegistryError> {
        let old = self.get(id).expect("existing agent").clone();
        let incoming: Vec<_> = self
            .targets
            .get(&id)
            .into_iter()
            .flatten()
            .copied()
            .collect();
        // Preflight every revision before changing any record or index.
        if old.revision == u64::MAX
            || incoming
                .iter()
                .any(|a| self.get(*a).expect("existing agent").revision == u64::MAX)
        {
            return Err(RegistryError::Exhausted);
        }
        for other in incoming {
            let mut record = self.get(other).expect("existing agent").clone();
            record.target = None;
            record.revision += 1;
            self.entities
                .replace_domain(record)
                .expect("existing target");
            self.dirty.insert(other);
            self.snapshot_dirty.insert(other);
        }
        self.targets.remove(&id);
        self.unindex(&old);
        let mut terminal = old;
        terminal
            .lifecycle
            .terminate(match state {
                LifeState::Dead => PersistentLife::Dead,
                LifeState::Removed => PersistentLife::Removed,
                _ => unreachable!("terminal state"),
            })
            .expect("prevalidated termination");
        terminal.health = 0.0;
        terminal.target = None;
        terminal.task = None;
        terminal.claim = None;
        terminal.intent = None;
        terminal.revision += 1;
        if state == LifeState::Dead && !terminal.inventory.is_empty() {
            let loot = LootRecord {
                source: id,
                region: terminal.region,
                position: terminal.position,
                items: std::mem::take(&mut terminal.inventory),
                revision: 0,
            };
            for item in &loot.items {
                self.loot_items.insert(item.id, id);
            }
            self.loot.insert(id, loot);
        }
        self.index(&terminal);
        self.entities
            .replace_domain(terminal)
            .expect("existing terminal record");
        self.dirty.insert(id);
        self.snapshot_dirty.insert(id);
        Ok(())
    }
}

impl From<ManagedEntityError> for RegistryError {
    fn from(error: ManagedEntityError) -> Self {
        match error {
            ManagedEntityError::Registry(error) => error.into(),
            ManagedEntityError::Lifecycle(error) => error.into(),
        }
    }
}

impl From<EntityRegistryError> for RegistryError {
    fn from(error: EntityRegistryError) -> Self {
        match error {
            EntityRegistryError::Duplicate => Self::DuplicateId,
            EntityRegistryError::Missing => Self::MissingAgent,
            EntityRegistryError::Exhausted => Self::Exhausted,
            EntityRegistryError::InvalidCursor => Self::InvalidCheckpoint,
            EntityRegistryError::InvalidLifecycle => Self::InvalidLifecycle,
        }
    }
}
impl From<LifecycleError> for RegistryError {
    fn from(error: LifecycleError) -> Self {
        match error {
            LifecycleError::InvalidTransition => Self::InvalidLifecycle,
            LifecycleError::StaleTransition => Self::StaleTransition,
            LifecycleError::Exhausted => Self::Exhausted,
        }
    }
}
