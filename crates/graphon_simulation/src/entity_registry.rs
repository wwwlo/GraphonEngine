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

/// Author-selected simulation category; it does not determine the LOD policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SimulationEntityKind {
    Npc,
    Vehicle,
    Physical,
    Interactive,
    Dynamic,
    Procedural,
}

/// Domain payload and lifecycle are persistent; runtime handles live in
/// EntityRepresentationManager, never in this record.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SimulationEntityRecord<P> {
    id: PersistentEntityId,
    kind: SimulationEntityKind,
    profile: SimulationProfile,
    lifecycle: EntityLifecycle,
    generation: u64,
    suspended: bool,
    payload: P,
}

impl<P> PersistentEntity for SimulationEntityRecord<P> {
    fn persistent_id(&self) -> PersistentEntityId {
        self.id
    }
    fn lifecycle(&self) -> EntityLifecycle {
        self.lifecycle
    }
    fn simulation_profile(&self) -> SimulationProfile {
        self.profile
    }
}

impl<P> SimulationEntityRecord<P> {
    pub fn new(
        id: PersistentEntityId,
        kind: SimulationEntityKind,
        profile: SimulationProfile,
        payload: P,
    ) -> Self {
        Self {
            id,
            kind,
            profile,
            lifecycle: EntityLifecycle::default(),
            generation: 0,
            suspended: false,
            payload,
        }
    }

    pub fn begin_transition(
        &mut self,
        phase: RepresentationPhase,
    ) -> Result<EntityTransition, ManagedEntityError> {
        if self.suspended {
            return Err(EntityRegistryError::InvalidLifecycle.into());
        }
        self.lifecycle.begin(&mut self.generation, phase)?;
        Ok(EntityTransition {
            entity: self.id,
            generation: self.generation,
            phase,
        })
    }

    pub fn finish_transition(
        &mut self,
        token: EntityTransition,
        success: bool,
    ) -> Result<(), ManagedEntityError> {
        if token.entity != self.id {
            return Err(crate::LifecycleError::StaleTransition.into());
        }
        self.lifecycle
            .finish(self.generation, token.generation, token.phase, success)?;
        Ok(())
    }

    pub fn update(
        &mut self,
        generation: u64,
        change: impl FnOnce(&mut P),
    ) -> Result<(), ManagedEntityError> {
        if generation != self.generation {
            return Err(crate::LifecycleError::StaleTransition.into());
        }
        if self.suspended || !self.lifecycle.existence().is_alive() {
            return Err(EntityRegistryError::InvalidLifecycle.into());
        }
        change(&mut self.payload);
        Ok(())
    }

    /// Relocation preserves the attached representation but invalidates work
    /// captured against its previous ownership generation.
    pub fn relocate(
        &mut self,
        expected_generation: u64,
        change: impl FnOnce(&mut P),
    ) -> Result<(), ManagedEntityError> {
        if self.generation != expected_generation {
            return Err(crate::LifecycleError::StaleTransition.into());
        }
        if self.suspended
            || !self.lifecycle.existence().is_alive()
            || self.lifecycle.representation() != RepresentationPhase::Attached
        {
            return Err(EntityRegistryError::InvalidLifecycle.into());
        }
        let next = self
            .generation
            .checked_add(1)
            .ok_or(EntityRegistryError::Exhausted)?;
        change(&mut self.payload);
        self.generation = next;
        Ok(())
    }

    pub fn set_suspended(&mut self, suspended: bool) -> Result<(), ManagedEntityError> {
        if !self.lifecycle.existence().is_alive()
            || self.lifecycle.representation() != RepresentationPhase::Absent
            || self.suspended == suspended
        {
            return Err(EntityRegistryError::InvalidLifecycle.into());
        }
        // A suspended owner must not accept results submitted before resume.
        // Advance the generation atomically with the lifecycle change.
        let next_generation = self
            .generation
            .checked_add(1)
            .ok_or(EntityRegistryError::Exhausted)?;
        self.generation = next_generation;
        self.suspended = suspended;
        Ok(())
    }

    pub fn terminate_detached(&mut self) -> Result<(), ManagedEntityError> {
        if self.lifecycle.representation() != RepresentationPhase::Absent {
            return Err(EntityRegistryError::InvalidLifecycle.into());
        }
        self.lifecycle.terminate(PersistentLife::Removed)?;
        self.suspended = false;
        Ok(())
    }

    pub fn validate_lifecycle(&self) -> Result<(), ManagedEntityError> {
        if (self.suspended
            && (!self.lifecycle.existence().is_alive()
                || self.lifecycle.representation() != RepresentationPhase::Absent))
            || (self.lifecycle.representation() != RepresentationPhase::Absent
                && self.generation == 0)
        {
            return Err(EntityRegistryError::InvalidLifecycle.into());
        }
        Ok(())
    }
    pub fn kind(&self) -> SimulationEntityKind {
        self.kind
    }
    pub fn generation(&self) -> u64 {
        self.generation
    }
    pub fn is_suspended(&self) -> bool {
        self.suspended
    }
    pub fn payload(&self) -> &P {
        &self.payload
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EntityTransition {
    entity: PersistentEntityId,
    generation: u64,
    phase: RepresentationPhase,
}

impl EntityTransition {
    pub fn entity(self) -> PersistentEntityId {
        self.entity
    }
    pub fn generation(self) -> u64 {
        self.generation
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ManagedEntityError {
    Registry(EntityRegistryError),
    Lifecycle(crate::LifecycleError),
}

impl From<EntityRegistryError> for ManagedEntityError {
    fn from(error: EntityRegistryError) -> Self {
        Self::Registry(error)
    }
}
impl From<crate::LifecycleError> for ManagedEntityError {
    fn from(error: crate::LifecycleError) -> Self {
        Self::Lifecycle(error)
    }
}

/// The existing registry, specialized for heterogeneous author-selected kinds.
/// P can itself be a domain enum; no parallel identity allocator is needed.
impl<P> PersistentEntityRegistry<SimulationEntityRecord<P>> {
    pub fn register_entity(
        &mut self,
        kind: SimulationEntityKind,
        profile: SimulationProfile,
        payload: P,
    ) -> Result<PersistentEntityId, ManagedEntityError> {
        let id = self.allocate_id()?;
        self.register(SimulationEntityRecord::new(id, kind, profile, payload))?;
        Ok(id)
    }

    fn entity_mut(
        &mut self,
        id: PersistentEntityId,
    ) -> Result<&mut SimulationEntityRecord<P>, ManagedEntityError> {
        self.records
            .get_mut(&id)
            .ok_or(EntityRegistryError::Missing.into())
    }

    /// Owner-thread logical updates do not depend on ECS residency.
    /// Reject writes captured before a representation transition.
    pub fn update_payload(
        &mut self,
        id: PersistentEntityId,
        expected_generation: u64,
        update: impl FnOnce(&mut P),
    ) -> Result<(), ManagedEntityError> {
        self.entity_mut(id)?.update(expected_generation, update)
    }

    pub fn activate(
        &mut self,
        id: PersistentEntityId,
    ) -> Result<EntityTransition, ManagedEntityError> {
        self.begin_entity_transition(id, RepresentationPhase::Attaching)
    }

    pub fn deactivate(
        &mut self,
        id: PersistentEntityId,
    ) -> Result<EntityTransition, ManagedEntityError> {
        self.begin_entity_transition(id, RepresentationPhase::Detaching)
    }

    fn begin_entity_transition(
        &mut self,
        id: PersistentEntityId,
        phase: RepresentationPhase,
    ) -> Result<EntityTransition, ManagedEntityError> {
        self.entity_mut(id)?.begin_transition(phase)
    }

    /// The host must confirm actual attach/detach or report failure. Tokens
    /// are single-use and cannot finish a different entity or generation.
    pub fn complete_transition(
        &mut self,
        token: EntityTransition,
        success: bool,
    ) -> Result<(), ManagedEntityError> {
        self.entity_mut(token.entity)?
            .finish_transition(token, success)
    }

    /// Pause logical simulation only after the host has detached its handles.
    pub fn suspend(&mut self, id: PersistentEntityId) -> Result<(), ManagedEntityError> {
        self.entity_mut(id)?.set_suspended(true)
    }

    pub fn resume(&mut self, id: PersistentEntityId) -> Result<(), ManagedEntityError> {
        self.entity_mut(id)?.set_suspended(false)
    }

    /// Destruction is terminal; an attached or transitioning record must
    /// first be detached, so no host representation is silently orphaned.
    pub fn destroy(&mut self, id: PersistentEntityId) -> Result<(), ManagedEntityError> {
        self.entity_mut(id)?.terminate_detached()
    }

    /// Restore logical state with no transient handles. Previously attached
    /// or pending records are detached and their old tokens invalidated.
    /// Hosts must rebuild representations explicitly after restoration.
    pub fn restore_entities(
        next_id: u64,
        records: impl IntoIterator<Item = SimulationEntityRecord<P>>,
    ) -> Result<Self, ManagedEntityError> {
        let mut registry = Self::restore(next_id, records)?;
        for record in registry.records.values_mut() {
            record.validate_lifecycle()?;
            // Even detached records can have pending logical jobs. Every load
            // invalidates tokens issued by the previous in-memory world.
            let next_generation = record
                .generation
                .checked_add(1)
                .ok_or(EntityRegistryError::Exhausted)?;
            if record.lifecycle.representation() != RepresentationPhase::Absent {
                record.lifecycle = EntityLifecycle::default();
            }
            record.generation = next_generation;
        }
        Ok(registry)
    }
}

#[cfg(test)]
mod managed_tests {
    use super::*;
    use crate::{EntityBinding, EntityRepresentationManager, LifecycleError};

    #[test]
    fn mixed_entity_kinds_share_allocator_and_lifecycle() {
        let kinds = [
            SimulationEntityKind::Npc,
            SimulationEntityKind::Vehicle,
            SimulationEntityKind::Physical,
            SimulationEntityKind::Interactive,
            SimulationEntityKind::Dynamic,
            SimulationEntityKind::Procedural,
        ];
        let mut registry = PersistentEntityRegistry::default();
        let mut representations = EntityRepresentationManager::default();
        let mut ids = Vec::new();
        for (index, kind) in kinds.into_iter().enumerate() {
            let id = registry
                .register_entity(kind, SimulationProfile::default(), index)
                .unwrap();
            ids.push(id);
            let token = registry.activate(id).unwrap();
            assert!(registry.activate(id).is_err());
            let handle = id.get() + 100;
            representations
                .attach(
                    id,
                    EntityBinding {
                        root: handle,
                        entities: vec![handle],
                    },
                    (),
                    token.generation(),
                )
                .unwrap();
            registry.complete_transition(token, true).unwrap();
            assert_eq!(
                registry.complete_transition(token, true),
                Err(ManagedEntityError::Lifecycle(
                    LifecycleError::StaleTransition
                ))
            );
            assert!(registry.destroy(id).is_err());
            assert!(registry.suspend(id).is_err());
            let detach = registry.deactivate(id).unwrap();
            representations.detach(id, token.generation()).unwrap();
            registry.complete_transition(detach, true).unwrap();
            registry.suspend(id).unwrap();
            assert!(registry.activate(id).is_err());
            assert_eq!(registry[&id].kind(), kind);
            assert_eq!(*registry[&id].payload(), index);
        }
        let yaml = serde_yaml_ng::to_string(&(
            registry.next_id(),
            registry.values().cloned().collect::<Vec<_>>(),
        ))
        .unwrap();
        let (cursor, records): (u64, Vec<SimulationEntityRecord<usize>>) =
            serde_yaml_ng::from_str(&yaml).unwrap();
        let mut restored = PersistentEntityRegistry::restore_entities(cursor, records).unwrap();
        for (index, id) in ids.into_iter().enumerate() {
            assert!(restored[&id].is_suspended());
            assert_eq!(*restored[&id].payload(), index);
            restored.resume(id).unwrap();
            restored.destroy(id).unwrap();
            assert!(restored.activate(id).is_err());
            assert_eq!(
                restored[&id].lifecycle().existence(),
                PersistentLife::Removed
            );
        }
        let next = restored
            .register_entity(
                SimulationEntityKind::Vehicle,
                SimulationProfile::default(),
                0,
            )
            .unwrap();
        assert_eq!(next.get(), cursor);
        assert!(representations.is_empty());
    }

    #[test]
    fn suspend_resume_rejects_work_from_prior_generation() {
        let mut registry = PersistentEntityRegistry::default();
        let id = registry
            .register_entity(
                SimulationEntityKind::Dynamic,
                SimulationProfile::default(),
                10_u32,
            )
            .unwrap();
        let stale_generation = registry[&id].generation();
        registry.suspend(id).unwrap();
        assert_eq!(
            registry.update_payload(id, stale_generation, |_| panic!("suspended write")),
            Err(ManagedEntityError::Lifecycle(
                LifecycleError::StaleTransition
            ))
        );
        registry.resume(id).unwrap();
        assert_eq!(
            registry.update_payload(id, stale_generation, |_| panic!("stale resumed write")),
            Err(ManagedEntityError::Lifecycle(
                LifecycleError::StaleTransition
            ))
        );
        let current_generation = registry[&id].generation();
        registry
            .update_payload(id, current_generation, |value| *value += 1)
            .unwrap();
        assert_eq!(*registry[&id].payload(), 11);
    }

    #[test]
    fn restoring_detached_entity_invalidates_prior_logical_jobs() {
        let mut registry = PersistentEntityRegistry::default();
        let id = registry
            .register_entity(
                SimulationEntityKind::Interactive,
                SimulationProfile::default(),
                17_u32,
            )
            .unwrap();
        let stale_generation = registry[&id].generation();
        let mut restored = PersistentEntityRegistry::restore_entities(
            registry.next_id(),
            registry.values().cloned(),
        )
        .unwrap();
        assert!(restored[&id].generation() > stale_generation);
        assert_eq!(
            restored.update_payload(id, stale_generation, |_| panic!("stale restored write")),
            Err(ManagedEntityError::Lifecycle(
                LifecycleError::StaleTransition
            ))
        );
        assert_eq!(*restored[&id].payload(), 17);
    }

    #[test]
    fn restore_invalidates_pending_tokens_and_preserves_payload() {
        let mut registry = PersistentEntityRegistry::default();
        let id = registry
            .register_entity(
                SimulationEntityKind::Vehicle,
                SimulationProfile::default(),
                80_u32,
            )
            .unwrap();
        registry.update_payload(id, 0, |fuel| *fuel -= 5).unwrap();
        let old = registry.activate(id).unwrap();
        let mut restored = PersistentEntityRegistry::restore_entities(
            registry.next_id(),
            registry.values().cloned(),
        )
        .unwrap();
        assert_eq!(
            restored[&id].lifecycle().representation(),
            RepresentationPhase::Absent
        );
        let fresh = restored.activate(id).unwrap();
        assert!(fresh.generation() > old.generation());
        assert_eq!(
            restored.complete_transition(old, true),
            Err(ManagedEntityError::Lifecycle(
                LifecycleError::StaleTransition
            ))
        );
        assert_eq!(
            restored.update_payload(id, old.generation(), |_| panic!("stale write")),
            Err(ManagedEntityError::Lifecycle(
                LifecycleError::StaleTransition
            ))
        );
        restored.complete_transition(fresh, false).unwrap();
        assert_eq!(*restored[&id].payload(), 75);
        assert_eq!(
            restored[&id].lifecycle().representation(),
            RepresentationPhase::Absent
        );
    }
}
