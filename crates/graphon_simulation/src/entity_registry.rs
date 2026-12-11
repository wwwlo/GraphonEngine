use crate::{
    EntityLifecycle, PersistentEntityId, PersistentLife, RepresentationPhase, SimulationProfile,
};
use std::collections::BTreeMap;

/// Domain-specific payload with a stable identity; never a transient scene handle.
pub trait PersistentEntity {
    fn persistent_id(&self) -> PersistentEntityId;
    fn lifecycle(&self) -> EntityLifecycle;
    fn simulation_profile(&self) -> SimulationProfile;
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntityRegistryError {
    Duplicate,
    Missing,
    Exhausted,
    InvalidCursor,
    InvalidLifecycle,
}

/// Canonical storage including tombstones. No erase operation.
#[derive(Clone, Debug)]
pub struct PersistentEntityRegistry<T: PersistentEntity> {
    records: BTreeMap<PersistentEntityId, T>,
    next_id: u64,
}
impl<T: PersistentEntity> Default for PersistentEntityRegistry<T> {
    fn default() -> Self {
        Self {
            records: BTreeMap::new(),
            next_id: 1,
        }
    }
}
impl<T: PersistentEntity> PersistentEntityRegistry<T> {
    pub fn next_id(&self) -> u64 {
        self.next_id
    }
    /// Candidate ID; consumed only by successful registration on the owner thread.
    pub fn allocate_id(&self) -> Result<PersistentEntityId, EntityRegistryError> {
        if self.next_id == u64::MAX {
            return Err(EntityRegistryError::Exhausted);
        }
        PersistentEntityId::new(self.next_id).map_err(|_| EntityRegistryError::Exhausted)
    }
    pub fn register(&mut self, record: T) -> Result<(), EntityRegistryError> {
        if record.lifecycle().existence() != PersistentLife::Alive
            || record.lifecycle().representation() != RepresentationPhase::Absent
        {
            return Err(EntityRegistryError::InvalidLifecycle);
        }
        self.insert(record)
    }
    fn insert(&mut self, record: T) -> Result<(), EntityRegistryError> {
        let id = record.persistent_id();
        if self.records.contains_key(&id) {
            return Err(EntityRegistryError::Duplicate);
        }
        let next = id
            .get()
            .checked_add(1)
            .ok_or(EntityRegistryError::Exhausted)?;
        self.records.insert(id, record);
        self.next_id = self.next_id.max(next);
        Ok(())
    }
    pub fn replace(&mut self, record: T) -> Result<(), EntityRegistryError> {
        let id = record.persistent_id();
        let slot = self
            .records
            .get_mut(&id)
            .ok_or(EntityRegistryError::Missing)?;
        let old = slot.lifecycle().existence();
        let new = record.lifecycle().existence();
        if !matches!(
            (old, new),
            (PersistentLife::Alive, _)
                | (
                    PersistentLife::Dead,
                    PersistentLife::Dead | PersistentLife::Removed
                )
                | (PersistentLife::Removed, PersistentLife::Removed)
        ) {
            return Err(EntityRegistryError::InvalidLifecycle);
        }
        *slot = record;
        Ok(())
    }
    pub fn restore(
        next_id: u64,
        records: impl IntoIterator<Item = T>,
    ) -> Result<Self, EntityRegistryError> {
        if next_id == 0 {
            return Err(EntityRegistryError::InvalidCursor);
        }
        let mut registry = Self::default();
        for record in records {
            if record.persistent_id().get() >= next_id {
                return Err(EntityRegistryError::InvalidCursor);
            }
            registry.insert(record)?;
        }
        registry.next_id = next_id;
        Ok(registry)
    }
    pub fn get(&self, id: &PersistentEntityId) -> Option<&T> {
        self.records.get(id)
    }
    pub fn contains_key(&self, id: &PersistentEntityId) -> bool {
        self.records.contains_key(id)
    }
    pub fn len(&self) -> usize {
        self.records.len()
    }
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }
    pub fn keys(&self) -> impl Iterator<Item = &PersistentEntityId> {
        self.records.keys()
    }
    pub fn values(&self) -> impl Iterator<Item = &T> {
        self.records.values()
    }
    pub fn iter(&self) -> impl Iterator<Item = (&PersistentEntityId, &T)> {
        self.records.iter()
    }
}
impl<T: PersistentEntity> std::ops::Index<&PersistentEntityId> for PersistentEntityRegistry<T> {
    type Output = T;
    fn index(&self, id: &PersistentEntityId) -> &T {
        &self.records[id]
    }
}
