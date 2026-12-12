use crate::{
    AgentHandoffState, AgentId, AgentRecord, AgentRegistry, LifeState, Pin, RegionId,
    RegistryError, ResidencyRegistry,
};
pub use graphon_simulation::EntityBinding;
use graphon_simulation::{EntityRepresentationManager, RepresentationError};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BridgeError {
    Registry(RegistryError),
    NotResident,
    Visible,
    InvalidBinding,
    Duplicate,
    UnsafePosition,
    Backend,
    Stale,
}
impl From<RegistryError> for BridgeError {
    fn from(e: RegistryError) -> Self {
        Self::Registry(e)
    }
}
#[derive(Clone, Debug)]
pub struct LocalObservation {
    pub region: RegionId,
    pub position: [f32; 3],
    pub state: AgentHandoffState,
}
/// Host operations must be atomic on failure; spawn must reserve fresh entity
/// IDs and clean up partial construction before returning an error.
pub trait AgentBackend {
    fn safe_position(&self, agent: &AgentRecord) -> Option<[f32; 3]>;
    fn visible(&self, region: RegionId, position: [f32; 3]) -> bool;
    fn spawn(
        &mut self,
        agent: &AgentRecord,
        position: [f32; 3],
    ) -> Result<EntityBinding, BridgeError>;
    fn observe(
        &mut self,
        agent: &AgentRecord,
        binding: &EntityBinding,
    ) -> Result<LocalObservation, BridgeError>;
    fn despawn(&mut self, binding: &EntityBinding) -> Result<(), BridgeError>;
    /// Transfer the representation to corpse/loot ownership, never spawn again.
    fn retire(&mut self, binding: &EntityBinding) -> Result<(), BridgeError>;
    /// A backend may retain the dead presentation as a region-owned corpse.
    /// Return the retained IDs (a subset of binding.entities), not a new live agent.
    fn retire_into_region(&mut self, binding: &EntityBinding) -> Result<Vec<u64>, BridgeError> {
        self.retire(binding)?;
        Ok(Vec::new())
    }
}
#[derive(Default)]
pub struct OnlineBridge {
    representations: EntityRepresentationManager<RegionId>,
    corpses: BTreeMap<AgentId, (RegionId, Vec<u64>)>,
}
impl OnlineBridge {
    pub fn corpses(&self) -> impl Iterator<Item = (AgentId, RegionId, &[u64])> + '_ {
        self.corpses
            .iter()
            .map(|(id, (r, ids))| (*id, *r, ids.as_slice()))
    }
    pub fn restore_corpse(&mut self, id: AgentId, region: RegionId, ids: Vec<u64>) {
        self.corpses.insert(id, (region, ids));
    }
    pub fn forget_region_corpses(&mut self, region: RegionId) {
        self.corpses.retain(|_, (r, _)| *r != region);
    }
    pub fn forget_corpse_entity(&mut self, entity: u64) {
        self.corpses.retain(|_, (_, ids)| {
            ids.retain(|id| *id != entity);
            !ids.is_empty()
        });
    }
    pub fn len(&self) -> usize {
        self.representations.len()
    }
    pub fn agents(&self) -> impl Iterator<Item = AgentId> + '_ {
        self.representations.entities()
    }
    pub fn region(&self, id: AgentId) -> Option<RegionId> {
        self.representations.get(id).map(|a| a.region)
    }
    pub fn sync_observation<B: AgentBackend>(
        &self,
        registry: &mut AgentRegistry,
        backend: &mut B,
        id: AgentId,
    ) -> Result<(), BridgeError> {
        let active = self.representations.get(id).ok_or(BridgeError::Stale)?;
        let record = registry.get(id).ok_or(RegistryError::MissingAgent)?.clone();
        if record.life() != LifeState::Active || record.generation != active.generation {
            return Err(BridgeError::Stale);
        }
        let observation = backend.observe(&record, &active.binding)?;
        if observation.region != active.region
            || observation.position.iter().any(|v| !v.is_finite())
        {
            return Err(BridgeError::UnsafePosition);
        }
        if record.position != observation.position
            || AgentHandoffState::from_record(&record) != observation.state
        {
            registry.apply_online_state(
                id,
                record.revision,
                observation.region,
                observation.position,
                observation.state,
            )?;
        }
        Ok(())
    }
    /// Reconcile an existing prefab after a save restore. No new entity is spawned.
    pub fn adopt_existing(
        &mut self,
        registry: &AgentRegistry,
        residency: &mut ResidencyRegistry,
        id: AgentId,
        binding: EntityBinding,
    ) -> Result<(), BridgeError> {
        let record = registry.get(id).ok_or(RegistryError::MissingAgent)?;
        if record.life() != LifeState::Active
            || !residency.loaded(record.region)
            || self.representations.get(id).is_some()
        {
            return Err(BridgeError::Stale);
        }
        self.representations
            .validate(id, &binding, record.generation)?;
        if binding
            .entities
            .iter()
            .any(|e| residency.owner(*e).is_some())
        {
            return Err(BridgeError::InvalidBinding);
        }
        residency
            .pin(record.region, Pin::Agent(id))
            .map_err(|_| BridgeError::NotResident)?;
        self.representations
            .attach(id, binding, record.region, record.generation)
            .expect("prevalidated adoption");
        Ok(())
    }
    pub fn is_empty(&self) -> bool {
        self.representations.is_empty()
    }
    pub fn agent_for(&self, entity: u64) -> Option<AgentId> {
        self.representations.owner(entity)
    }
    pub fn forget_child(&mut self, entity: u64) {
        self.representations.forget_child(entity);
    }
    pub fn binding(&self, id: AgentId) -> Option<&EntityBinding> {
        self.representations.get(id).map(|a| &a.binding)
    }
    fn remove_binding(&mut self, id: AgentId, generation: u64) {
        self.representations
            .detach(id, generation)
            .expect("prevalidated detach");
    }
    pub fn materialize<B: AgentBackend>(
        &mut self,
        registry: &mut AgentRegistry,
        residency: &mut ResidencyRegistry,
        backend: &mut B,
        id: AgentId,
    ) -> Result<(), BridgeError> {
        if self.representations.get(id).is_some() {
            return Err(BridgeError::Duplicate);
        }
        let record = registry.get(id).ok_or(RegistryError::MissingAgent)?.clone();
        if record.life() != LifeState::Unmaterialized {
            return Err(BridgeError::Stale);
        }
        if !residency.loaded(record.region) {
            return Err(BridgeError::NotResident);
        }
        if record.revision > u64::MAX - 3 {
            return Err(RegistryError::Exhausted.into());
        }
        let position = backend
            .safe_position(&record)
            .filter(|p| p.iter().all(|v| v.is_finite()))
            .ok_or(BridgeError::UnsafePosition)?;
        if backend.visible(record.region, position) {
            return Err(BridgeError::Visible);
        }
        residency
            .pin(record.region, Pin::Agent(id))
            .map_err(|_| BridgeError::NotResident)?;
        let token = match registry.begin_transition(id, record.revision, LifeState::Activating) {
            Ok(t) => t,
            Err(e) => {
                residency.unpin(record.region, Pin::Agent(id));
                return Err(e.into());
            }
        };
        let binding = match backend.spawn(&record, position) {
            Ok(b) => b,
            Err(e) => {
                registry.finish_transition(token, false)?;
                residency.unpin(record.region, Pin::Agent(id));
                return Err(e);
            }
        };
        let unique: BTreeSet<_> = binding.entities.iter().copied().collect();
        if self
            .representations
            .validate(id, &binding, token.generation)
            .is_err()
            || unique.iter().any(|e| residency.owner(*e).is_some())
        {
            // A malformed backend binding must not delete an existing agent.
            // Rollback is the backend's responsibility when IDs overlap.
            let cleanup = if unique
                .iter()
                .all(|e| !self.representations.owner(*e).is_some() && residency.owner(*e).is_none())
            {
                backend.despawn(&binding)
            } else {
                Ok(())
            };
            registry.finish_transition(token, false)?;
            residency.unpin(record.region, Pin::Agent(id));
            cleanup?;
            return Err(BridgeError::InvalidBinding);
        }
        let revision = registry.get(id).unwrap().revision;
        registry.set_location(id, revision, record.region, position)?;
        registry.finish_transition(token, true)?;
        self.representations
            .attach(id, binding, record.region, token.generation)
            .expect("prevalidated materialization");
        Ok(())
    }
    pub fn dematerialize<B: AgentBackend>(
        &mut self,
        registry: &mut AgentRegistry,
        residency: &mut ResidencyRegistry,
        backend: &mut B,
        id: AgentId,
    ) -> Result<(), BridgeError> {
        let active = self
            .representations
            .get(id)
            .ok_or(BridgeError::Stale)?
            .clone();
        let record = registry.get(id).ok_or(RegistryError::MissingAgent)?.clone();
        if record.life() != LifeState::Active || record.generation != active.generation {
            return Err(BridgeError::Stale);
        }
        if record.revision > u64::MAX - 3 {
            return Err(RegistryError::Exhausted.into());
        }
        let observation = backend.observe(&record, &active.binding)?;
        if observation.region != active.region
            || observation.position.iter().any(|v| !v.is_finite())
        {
            return Err(BridgeError::UnsafePosition);
        }
        if backend.visible(observation.region, observation.position) {
            return Err(BridgeError::Visible);
        }
        registry.validate_online_state(
            id,
            observation.region,
            observation.position,
            &observation.state,
        )?;
        let token = registry.begin_transition(id, record.revision, LifeState::Deactivating)?;
        if let Err(e) = backend.despawn(&active.binding) {
            registry.finish_transition(token, false)?;
            self.representations
                .refresh_generation(id, active.generation, token.generation)
                .expect("rollback generation");
            return Err(e);
        }
        let revision = registry.get(id).unwrap().revision;
        registry.apply_online_state(
            id,
            revision,
            observation.region,
            observation.position,
            observation.state,
        )?;
        registry.finish_transition(token, true)?;
        self.remove_binding(id, active.generation);
        residency.unpin(active.region, Pin::Agent(id));
        Ok(())
    }
    pub fn reconcile_death<B: AgentBackend>(
        &mut self,
        registry: &AgentRegistry,
        residency: &mut ResidencyRegistry,
        backend: &mut B,
        id: AgentId,
    ) -> Result<(), BridgeError> {
        let active = self
            .representations
            .get(id)
            .ok_or(BridgeError::Stale)?
            .clone();
        let record = registry.get(id).ok_or(RegistryError::MissingAgent)?;
        match record.life() {
            LifeState::Dead => {
                if !residency.can_adopt(active.region, &active.binding.entities) {
                    return Err(BridgeError::InvalidBinding);
                }
                let retained = backend.retire_into_region(&active.binding)?;
                if retained
                    .iter()
                    .any(|e| !active.binding.entities.contains(e))
                {
                    return Err(BridgeError::InvalidBinding);
                }
                residency
                    .adopt_entities(active.region, &retained)
                    .map_err(|_| BridgeError::InvalidBinding)?;
                if !retained.is_empty() {
                    self.corpses.insert(id, (active.region, retained));
                }
            }
            LifeState::Removed => backend.despawn(&active.binding)?,
            _ => return Err(BridgeError::Stale),
        }
        self.remove_binding(id, active.generation);
        residency.unpin(active.region, Pin::Agent(id));
        Ok(())
    }
}

impl From<RepresentationError> for BridgeError {
    fn from(error: RepresentationError) -> Self {
        match error {
            RepresentationError::Duplicate => Self::Duplicate,
            RepresentationError::InvalidBinding => Self::InvalidBinding,
            RepresentationError::Stale => Self::Stale,
        }
    }
}
