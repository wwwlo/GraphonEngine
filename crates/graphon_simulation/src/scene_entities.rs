//! One persistent allocator and scene-node index for domain records and scene objects.
use crate::{
    EntityRegistryError, ManagedEntityError, PersistentEntity, PersistentEntityId,
    PersistentEntityRegistry, PersistentLife, RegionId, RepresentationPhase, SimulationEntityKind,
    SimulationEntityRecord, SimulationProfile,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Stable scene-node reference, not a transient physics/render handle.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SimulationObjectState {
    pub node_uid: u64,
    pub region: RegionId,
    pub transform: [f32; 16],
}
impl SimulationObjectState {
    fn valid(&self) -> bool {
        self.node_uid != 0 && self.transform.iter().all(|v| v.is_finite())
    }
}
pub type SimulationObjectRecord = SimulationEntityRecord<SimulationObjectState>;
/// Fully resolved host input, validated as a batch before materialization.
pub type SimulationObjectRegistration = (
    SimulationEntityKind,
    SimulationProfile,
    SimulationObjectState,
);

#[derive(Clone, Debug)]
enum StoredEntity<D> {
    Domain(D),
    Object(SimulationObjectRecord),
}
impl<D: PersistentEntity> PersistentEntity for StoredEntity<D> {
    fn persistent_id(&self) -> PersistentEntityId {
        match self {
            Self::Domain(a) => a.persistent_id(),
            Self::Object(o) => o.persistent_id(),
        }
    }
    fn lifecycle(&self) -> crate::EntityLifecycle {
        match self {
            Self::Domain(a) => a.lifecycle(),
            Self::Object(o) => o.lifecycle(),
        }
    }
    fn simulation_profile(&self) -> SimulationProfile {
        match self {
            Self::Domain(a) => a.simulation_profile(),
            Self::Object(o) => o.simulation_profile(),
        }
    }
}
impl<D> StoredEntity<D> {
    fn domain(&self) -> Option<&D> {
        match self {
            Self::Domain(a) => Some(a),
            _ => None,
        }
    }
    fn object(&self) -> Option<&SimulationObjectRecord> {
        match self {
            Self::Object(o) => Some(o),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SceneEntityError {
    DuplicateId,
    InvalidRecord,
    MissingEntity,
    InvalidReference,
    InvalidLifecycle,
    InvalidCheckpoint,
    Exhausted,
    Managed(ManagedEntityError),
}
impl From<EntityRegistryError> for SceneEntityError {
    fn from(error: EntityRegistryError) -> Self {
        Self::Managed(error.into())
    }
}
impl From<ManagedEntityError> for SceneEntityError {
    fn from(error: ManagedEntityError) -> Self {
        Self::Managed(error)
    }
}

/// The domain type can be a plain SimulationEntityHeader. No NPC runtime is required.
#[derive(Clone, Debug)]
pub struct SimulationEntityStore<D: PersistentEntity = crate::SimulationEntityHeader> {
    entities: PersistentEntityRegistry<StoredEntity<D>>,
    object_nodes: BTreeMap<u64, PersistentEntityId>,
}
impl<D: PersistentEntity> Default for SimulationEntityStore<D> {
    fn default() -> Self {
        Self {
            entities: Default::default(),
            object_nodes: BTreeMap::new(),
        }
    }
}
impl<D: PersistentEntity> SimulationEntityStore<D> {
    pub fn next_id(&self) -> u64 {
        self.entities.next_id()
    }
    pub fn allocate_id(&self) -> Result<PersistentEntityId, EntityRegistryError> {
        self.entities.allocate_id()
    }
    pub fn contains_key(&self, id: &PersistentEntityId) -> bool {
        self.entities.contains_key(id)
    }
    pub fn len(&self) -> usize {
        self.entities.len()
    }
    pub fn is_empty(&self) -> bool {
        self.entities.is_empty()
    }
    pub fn domain(&self, id: PersistentEntityId) -> Option<&D> {
        self.entities.get(&id)?.domain()
    }
    pub fn domain_records(&self) -> impl Iterator<Item = (&PersistentEntityId, &D)> {
        self.entities
            .iter()
            .filter_map(|(id, entry)| entry.domain().map(|value| (id, value)))
    }
    pub fn register_domain(&mut self, value: D) -> Result<(), EntityRegistryError> {
        self.entities.register(StoredEntity::Domain(value))
    }
    pub fn replace_domain(&mut self, value: D) -> Result<(), EntityRegistryError> {
        if self.domain(value.persistent_id()).is_none() {
            return Err(EntityRegistryError::Missing);
        }
        self.entities.replace(StoredEntity::Domain(value))
    }
    pub fn restore(
        next_id: u64,
        domain: Vec<D>,
        objects: Vec<SimulationObjectRecord>,
    ) -> Result<Self, SceneEntityError> {
        let mut object_nodes = BTreeMap::new();
        for object in &objects {
            if object.kind() == SimulationEntityKind::Npc
                || !object.payload().valid()
                || object.validate_lifecycle().is_err()
                || object.lifecycle().existence() == PersistentLife::Dead
                || (object.lifecycle().existence().is_alive()
                    && object_nodes
                        .insert(object.payload().node_uid, object.persistent_id())
                        .is_some())
            {
                return Err(SceneEntityError::InvalidCheckpoint);
            }
        }
        let entities = PersistentEntityRegistry::restore(
            next_id,
            domain
                .into_iter()
                .map(StoredEntity::Domain)
                .chain(objects.into_iter().map(StoredEntity::Object)),
        )?;

        Ok(Self {
            entities,
            object_nodes,
        })
    }
    pub fn objects(&self) -> impl Iterator<Item = &SimulationObjectRecord> {
        self.entities.values().filter_map(StoredEntity::object)
    }
    pub fn object(&self, id: PersistentEntityId) -> Option<&SimulationObjectRecord> {
        self.entities.get(&id).and_then(StoredEntity::object)
    }
    pub fn object_for_node(&self, node_uid: u64) -> Option<PersistentEntityId> {
        self.object_nodes.get(&node_uid).copied()
    }
    pub fn validate_object_registrations(
        &self,
        registrations: &[SimulationObjectRegistration],
    ) -> Result<(), SceneEntityError> {
        let mut nodes = BTreeSet::new();
        self.entities
            .next_id()
            .checked_add(
                u64::try_from(registrations.len()).map_err(|_| SceneEntityError::Exhausted)?,
            )
            .ok_or(SceneEntityError::Exhausted)?;
        for (kind, _, state) in registrations {
            if *kind == SimulationEntityKind::Npc || !state.valid() {
                return Err(SceneEntityError::InvalidRecord);
            }
            if self.object_nodes.contains_key(&state.node_uid) || !nodes.insert(state.node_uid) {
                return Err(SceneEntityError::DuplicateId);
            }
        }
        Ok(())
    }
    /// Synchronous owner-thread commit after the host has attached all nodes.
    pub fn register_resident_objects(
        &mut self,
        registrations: Vec<SimulationObjectRegistration>,
    ) -> Result<Vec<PersistentEntityId>, SceneEntityError> {
        self.validate_object_registrations(&registrations)?;
        let mut ids = Vec::with_capacity(registrations.len());
        for (kind, profile, state) in registrations {
            let pose = state.transform;
            let id = self
                .register_object(kind, profile, state)
                .expect("prevalidated object registration");
            self.confirm_object_residency(id, true, pose)
                .expect("fresh object activation");
            ids.push(id);
        }
        Ok(ids)
    }
    pub fn register_object(
        &mut self,
        kind: SimulationEntityKind,
        profile: SimulationProfile,
        state: SimulationObjectState,
    ) -> Result<PersistentEntityId, SceneEntityError> {
        if kind == SimulationEntityKind::Npc || !state.valid() {
            return Err(SceneEntityError::InvalidRecord);
        }
        if self.object_nodes.contains_key(&state.node_uid) {
            return Err(SceneEntityError::DuplicateId);
        }
        let id = self.entities.allocate_id()?;
        let node = state.node_uid;
        self.entities
            .register(StoredEntity::Object(SimulationEntityRecord::new(
                id, kind, profile, state,
            )))?;
        self.object_nodes.insert(node, id);
        Ok(id)
    }
    /// Called only after the actual host representation exists or is retired.
    /// This operation is atomic with the persistent payload update.
    fn prepare_object_residency(
        &self,
        id: PersistentEntityId,
        resident: bool,
        transform: [f32; 16],
    ) -> Result<SimulationObjectRecord, SceneEntityError> {
        if transform.iter().any(|v| !v.is_finite()) {
            return Err(SceneEntityError::InvalidRecord);
        }
        let mut record = self
            .object(id)
            .cloned()
            .ok_or(SceneEntityError::MissingEntity)?;
        if !record.lifecycle().existence().is_alive() {
            return Err(SceneEntityError::InvalidLifecycle);
        }
        let expected = if resident {
            RepresentationPhase::Attached
        } else {
            RepresentationPhase::Absent
        };
        record.update(record.generation(), |state| state.transform = transform)?;
        if record.lifecycle().representation() != expected {
            let phase = if resident {
                RepresentationPhase::Attaching
            } else {
                RepresentationPhase::Detaching
            };
            let token = record.begin_transition(phase)?;
            record.finish_transition(token, true)?;
        }
        Ok(record)
    }
    pub fn validate_object_residency(
        &self,
        id: PersistentEntityId,
        resident: bool,
        transform: [f32; 16],
    ) -> Result<(), SceneEntityError> {
        self.prepare_object_residency(id, resident, transform)
            .map(|_| ())
    }
    pub fn confirm_object_residency(
        &mut self,
        id: PersistentEntityId,
        resident: bool,
        transform: [f32; 16],
    ) -> Result<(), SceneEntityError> {
        let record = self.prepare_object_residency(id, resident, transform)?;
        self.entities.replace(StoredEntity::Object(record))?;
        Ok(())
    }
    /// Validate the complete batch before changing any persistent record.
    fn prepare_object_relocations(
        &self,
        from: RegionId,
        to: RegionId,
        updates: &[(PersistentEntityId, u64, [f32; 16])],
    ) -> Result<Vec<SimulationObjectRecord>, SceneEntityError> {
        if from == to {
            return Err(SceneEntityError::InvalidReference);
        }
        let mut unique = BTreeSet::new();
        let mut prepared = Vec::with_capacity(updates.len());
        for (id, generation, transform) in updates {
            if !unique.insert(*id) {
                return Err(SceneEntityError::DuplicateId);
            }
            if transform.iter().any(|v| !v.is_finite()) {
                return Err(SceneEntityError::InvalidRecord);
            }
            let mut record = self
                .object(*id)
                .cloned()
                .ok_or(SceneEntityError::MissingEntity)?;
            if record.payload().region != from
                || self.object_nodes.get(&record.payload().node_uid) != Some(id)
            {
                return Err(SceneEntityError::InvalidReference);
            }
            record.relocate(*generation, |state| {
                state.region = to;
                state.transform = *transform;
            })?;
            prepared.push(record);
        }
        Ok(prepared)
    }
    pub fn validate_object_relocations(
        &self,
        from: RegionId,
        to: RegionId,
        updates: &[(PersistentEntityId, u64, [f32; 16])],
    ) -> Result<(), SceneEntityError> {
        self.prepare_object_relocations(from, to, updates)
            .map(|_| ())
    }
    pub fn relocate_objects(
        &mut self,
        from: RegionId,
        to: RegionId,
        updates: &[(PersistentEntityId, u64, [f32; 16])],
    ) -> Result<(), SceneEntityError> {
        let prepared = self.prepare_object_relocations(from, to, updates)?;
        for record in prepared {
            self.entities
                .replace(StoredEntity::Object(record))
                .expect("prevalidated object relocation");
        }
        Ok(())
    }
    pub(crate) fn destroy_resident(
        &mut self,
        id: PersistentEntityId,
        transform: [f32; 16],
    ) -> Result<(), SceneEntityError> {
        let mut record = self.prepare_object_residency(id, false, transform)?;
        let node = record.payload().node_uid;
        if self.object_nodes.get(&node) != Some(&id) {
            return Err(SceneEntityError::InvalidReference);
        }
        record.terminate_detached()?;
        self.entities.replace(StoredEntity::Object(record))?;
        self.object_nodes.remove(&node);
        Ok(())
    }

    pub fn destroy_object(&mut self, id: PersistentEntityId) -> Result<(), SceneEntityError> {
        let mut record = self
            .object(id)
            .cloned()
            .ok_or(SceneEntityError::MissingEntity)?;
        if !record.lifecycle().existence().is_alive()
            || self.object_nodes.get(&record.payload().node_uid) != Some(&id)
        {
            return Err(SceneEntityError::InvalidLifecycle);
        }
        record.terminate_detached()?;
        let node = record.payload().node_uid;
        self.entities.replace(StoredEntity::Object(record))?;
        self.object_nodes.remove(&node);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mixed_scene_without_npcs_restores_identity_and_rejects_stale_transfer() {
        let mut store = SimulationEntityStore::<crate::SimulationEntityHeader>::default();
        let a = RegionId::new(1).unwrap();
        let b = RegionId::new(2).unwrap();
        let mut pose = [0.; 16];
        for i in [0, 5, 10, 15] {
            pose[i] = 1.;
        }
        let register = |kind, node_uid| {
            (
                kind,
                SimulationProfile::default(),
                SimulationObjectState {
                    node_uid,
                    region: a,
                    transform: pose,
                },
            )
        };
        let ids = store
            .register_resident_objects(vec![
                register(SimulationEntityKind::Procedural, 10),
                register(SimulationEntityKind::Interactive, 11),
            ])
            .unwrap();
        let id = ids[0];
        let generation = store.object(id).unwrap().generation();
        assert!(store
            .register_domain(crate::SimulationEntityHeader::new(id, a))
            .is_err());
        assert!(store
            .replace_domain(crate::SimulationEntityHeader::new(id, a))
            .is_err());
        store
            .relocate_objects(a, b, &[(id, generation, pose)])
            .unwrap();
        assert!(store
            .relocate_objects(b, a, &[(id, generation, pose)])
            .is_err());
        store.confirm_object_residency(id, false, pose).unwrap();
        store.destroy_object(id).unwrap();
        let records = store.objects().cloned().collect();
        let restored = SimulationEntityStore::<crate::SimulationEntityHeader>::restore(
            store.next_id(),
            vec![],
            records,
        )
        .unwrap();
        assert_eq!(restored.object_for_node(10), None);
        assert_eq!(restored.object_for_node(11), Some(ids[1]));
        assert_eq!(restored.len(), 2);
        assert_eq!(restored.allocate_id().unwrap().get(), 3);
    }
}
