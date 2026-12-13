use crate::{AssetUid, PersistentEntityId as AgentId, RegionId, SimulationEpoch};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResidencyError {
    Unknown,
    Duplicate,
    Busy,
    Pinned,
    Stale,
    InvalidEntities,
    Exhausted,
    Backend,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Pin {
    Player,
    Session,
    Observer,
    Quest(u64),
    Transition(AgentId),
    Interaction(AgentId),
    Agent(AgentId),
    DebugObserver,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResidencyState {
    Unloaded,
    Loading,
    Loaded,
    Unloading,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RegionToken {
    pub epoch: SimulationEpoch,
    pub region: RegionId,
    pub generation: u64,
    pub phase: ResidencyState,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegionResidencyDiagnostic {
    pub region: RegionId,
    pub state: ResidencyState,
    pub generation: u64,
    pub entity_count: usize,
    pub pins: Vec<Pin>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResidencyDiagnostics {
    pub owned_entities: usize,
    pub regions: Vec<RegionResidencyDiagnostic>,
}
#[derive(Clone, Debug)]
struct Entry {
    scene: AssetUid,
    state: ResidencyState,
    generation: u64,
    entities: BTreeSet<u64>,
    pins: BTreeSet<Pin>,
}
pub struct ResidencyRegistry {
    epoch: SimulationEpoch,
    entries: BTreeMap<RegionId, Entry>,
    owners: BTreeMap<u64, RegionId>,
}
impl Default for ResidencyRegistry {
    fn default() -> Self {
        Self {
            epoch: SimulationEpoch::allocate(),
            entries: BTreeMap::new(),
            owners: BTreeMap::new(),
        }
    }
}
impl ResidencyRegistry {
    pub fn epoch(&self) -> SimulationEpoch {
        self.epoch
    }
    pub fn register(&mut self, region: RegionId, scene: AssetUid) -> Result<(), ResidencyError> {
        if self.entries.contains_key(&region) {
            return Err(ResidencyError::Duplicate);
        }
        self.entries.insert(
            region,
            Entry {
                scene,
                state: ResidencyState::Unloaded,
                generation: 0,
                entities: BTreeSet::new(),
                pins: BTreeSet::new(),
            },
        );
        Ok(())
    }
    pub fn scene(&self, region: RegionId) -> Option<AssetUid> {
        self.entries.get(&region).map(|e| e.scene)
    }
    pub fn state(&self, region: RegionId) -> Option<ResidencyState> {
        self.entries.get(&region).map(|e| e.state)
    }
    pub fn loaded(&self, region: RegionId) -> bool {
        self.state(region) == Some(ResidencyState::Loaded)
    }
    pub fn entities(&self, region: RegionId) -> Option<Vec<u64>> {
        self.entries
            .get(&region)
            .map(|e| e.entities.iter().copied().collect())
    }
    pub fn can_adopt(&self, region: RegionId, ids: &[u64]) -> bool {
        let mut seen = BTreeSet::new();
        self.loaded(region)
            && ids
                .iter()
                .all(|id| *id != 0 && !self.owners.contains_key(id) && seen.insert(*id))
    }
    pub fn adopt_entities(&mut self, region: RegionId, ids: &[u64]) -> Result<(), ResidencyError> {
        if !self.can_adopt(region, ids) {
            return Err(ResidencyError::InvalidEntities);
        }
        let e = self.entries.get_mut(&region).unwrap();
        for id in ids {
            e.entities.insert(*id);
            self.owners.insert(*id, region);
        }
        Ok(())
    }
    pub fn validate_transfer(
        &self,
        from: RegionId,
        to: RegionId,
        ids: &[u64],
    ) -> Result<(), ResidencyError> {
        if from == to || !self.loaded(from) || !self.loaded(to) {
            return Err(ResidencyError::Busy);
        }
        let mut unique = BTreeSet::new();
        if ids.is_empty()
            || ids
                .iter()
                .any(|id| !unique.insert(*id) || self.owner(*id) != Some(from))
        {
            return Err(ResidencyError::InvalidEntities);
        }
        Ok(())
    }
    pub fn transfer_entities(
        &mut self,
        from: RegionId,
        to: RegionId,
        ids: &[u64],
    ) -> Result<(), ResidencyError> {
        self.validate_transfer(from, to, ids)?;
        for id in ids {
            self.entries.get_mut(&from).unwrap().entities.remove(id);
            self.entries.get_mut(&to).unwrap().entities.insert(*id);
            self.owners.insert(*id, to);
        }
        Ok(())
    }
    pub fn release_entity(&mut self, entity: u64) {
        if let Some(region) = self.owners.remove(&entity) {
            if let Some(e) = self.entries.get_mut(&region) {
                e.entities.remove(&entity);
            }
        }
    }
    pub fn owner(&self, entity: u64) -> Option<RegionId> {
        self.owners.get(&entity).copied()
    }
    pub fn diagnostics(&self) -> ResidencyDiagnostics {
        ResidencyDiagnostics {
            owned_entities: self.owners.len(),
            regions: self
                .entries
                .iter()
                .map(|(region, e)| RegionResidencyDiagnostic {
                    region: *region,
                    state: e.state,
                    generation: e.generation,
                    entity_count: e.entities.len(),
                    pins: e.pins.iter().copied().collect(),
                })
                .collect(),
        }
    }
    pub fn validate(&self) -> Result<(), ResidencyError> {
        let mut seen = BTreeSet::new();
        for (region, e) in &self.entries {
            if matches!(e.state, ResidencyState::Unloaded | ResidencyState::Loading)
                && !e.entities.is_empty()
            {
                return Err(ResidencyError::InvalidEntities);
            }
            for id in &e.entities {
                if *id == 0 || !seen.insert(*id) || self.owners.get(id) != Some(region) {
                    return Err(ResidencyError::InvalidEntities);
                }
            }
        }
        if self.owners.len() != seen.len() {
            return Err(ResidencyError::InvalidEntities);
        }
        for (id, region) in &self.owners {
            if *id == 0
                || !self
                    .entries
                    .get(region)
                    .is_some_and(|e| e.entities.contains(id))
            {
                return Err(ResidencyError::InvalidEntities);
            }
        }
        Ok(())
    }
    pub fn pin(&mut self, region: RegionId, pin: Pin) -> Result<(), ResidencyError> {
        let e = self
            .entries
            .get_mut(&region)
            .ok_or(ResidencyError::Unknown)?;
        if e.state == ResidencyState::Unloading {
            return Err(ResidencyError::Busy);
        }
        e.pins.insert(pin);
        Ok(())
    }
    /// Agent pins are derived from active bindings; external pins are persistent facts.
    pub fn external_pins(&self) -> Vec<(RegionId, Pin)> {
        self.entries
            .iter()
            .flat_map(|(r, e)| {
                e.pins
                    .iter()
                    .filter(|p| !matches!(p, Pin::Agent(_) | Pin::Observer | Pin::DebugObserver))
                    .map(|p| (*r, *p))
            })
            .collect()
    }
    pub fn has_pin(&self, region: RegionId, pin: Pin) -> bool {
        self.entries
            .get(&region)
            .is_some_and(|e| e.pins.contains(&pin))
    }
    pub fn pinned(&self, region: RegionId) -> bool {
        self.entries
            .get(&region)
            .is_some_and(|e| !e.pins.is_empty())
    }
    pub fn unpin(&mut self, region: RegionId, pin: Pin) {
        if let Some(e) = self.entries.get_mut(&region) {
            e.pins.remove(&pin);
        }
    }
    pub fn begin(
        &mut self,
        region: RegionId,
        phase: ResidencyState,
    ) -> Result<RegionToken, ResidencyError> {
        let e = self
            .entries
            .get_mut(&region)
            .ok_or(ResidencyError::Unknown)?;
        if !matches!(
            (e.state, phase),
            (ResidencyState::Unloaded, ResidencyState::Loading)
                | (ResidencyState::Loaded, ResidencyState::Unloading)
        ) {
            return Err(ResidencyError::Busy);
        }
        if phase == ResidencyState::Unloading && !e.pins.is_empty() {
            return Err(ResidencyError::Pinned);
        }
        e.generation = e
            .generation
            .checked_add(1)
            .ok_or(ResidencyError::Exhausted)?;
        e.state = phase;
        Ok(RegionToken {
            epoch: self.epoch,
            region,
            generation: e.generation,
            phase,
        })
    }
    fn check(&self, t: RegionToken) -> Result<&Entry, ResidencyError> {
        if t.epoch != self.epoch {
            return Err(ResidencyError::Stale);
        }
        let e = self.entries.get(&t.region).ok_or(ResidencyError::Unknown)?;
        if e.generation != t.generation
            || e.state != t.phase
            || !matches!(t.phase, ResidencyState::Loading | ResidencyState::Unloading)
        {
            return Err(ResidencyError::Stale);
        }
        Ok(e)
    }
    pub fn validate_load(&self, t: RegionToken, entities: &[u64]) -> Result<(), ResidencyError> {
        self.check(t)?;
        if t.phase != ResidencyState::Loading {
            return Err(ResidencyError::Stale);
        }
        let mut unique = BTreeSet::new();
        if entities
            .iter()
            .any(|id| *id == 0 || self.owners.contains_key(id) || !unique.insert(*id))
        {
            return Err(ResidencyError::InvalidEntities);
        }
        Ok(())
    }
    pub fn finish_load(&mut self, t: RegionToken, entities: &[u64]) -> Result<(), ResidencyError> {
        self.validate_load(t, entities)?;
        let e = self.entries.get_mut(&t.region).unwrap();
        e.entities.extend(entities.iter().copied());
        e.state = ResidencyState::Loaded;
        for id in entities {
            self.owners.insert(*id, t.region);
        }
        Ok(())
    }
    pub fn unload_entities(&self, t: RegionToken) -> Result<Vec<u64>, ResidencyError> {
        let e = self.check(t)?;
        if t.phase != ResidencyState::Unloading {
            return Err(ResidencyError::Stale);
        }
        Ok(e.entities.iter().copied().collect())
    }
    pub fn finish_unload(&mut self, t: RegionToken) -> Result<(), ResidencyError> {
        let ids = self.unload_entities(t)?;
        for id in ids {
            self.owners.remove(&id);
        }
        let e = self.entries.get_mut(&t.region).unwrap();
        e.entities.clear();
        e.state = ResidencyState::Unloaded;
        Ok(())
    }
    pub fn rollback(&mut self, t: RegionToken) -> Result<(), ResidencyError> {
        self.check(t)?;
        let e = self.entries.get_mut(&t.region).unwrap();
        e.state = if t.phase == ResidencyState::Loading {
            ResidencyState::Unloaded
        } else {
            ResidencyState::Loaded
        };
        Ok(())
    }
}
/// Backend contract: preparation can run off-thread; commit must run on the
/// World owner thread. Failure must leave the previous world unchanged.
pub trait RegionBackend {
    type Prepared;
    fn entity_ids(prepared: &Self::Prepared) -> Vec<u64>;
    fn attach(&mut self, prepared: Self::Prepared) -> Result<(), ResidencyError>;
    fn detach(&mut self, entities: &[u64]) -> Result<(), ResidencyError>;
}
impl ResidencyRegistry {
    pub fn commit_load<B: RegionBackend>(
        &mut self,
        t: RegionToken,
        prepared: B::Prepared,
        backend: &mut B,
    ) -> Result<(), ResidencyError> {
        let ids = B::entity_ids(&prepared);
        if let Err(e) = self.validate_load(t, &ids) {
            let _ = self.rollback(t);
            return Err(e);
        }
        if let Err(e) = backend.attach(prepared) {
            self.rollback(t)?;
            return Err(e);
        }
        self.finish_load(t, &ids)
    }
    pub fn commit_unload<B: RegionBackend>(
        &mut self,
        t: RegionToken,
        backend: &mut B,
    ) -> Result<(), ResidencyError> {
        let ids = self.unload_entities(t)?;
        if let Err(e) = backend.detach(&ids) {
            self.rollback(t)?;
            return Err(e);
        }
        self.finish_unload(t)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn region_callbacks_cannot_cross_restore_even_with_matching_generations() {
        let region = RegionId::new(1).unwrap();
        let start = || {
            let mut registry = ResidencyRegistry::default();
            registry
                .register(region, AssetUid::new(1).unwrap())
                .unwrap();
            let token = registry.begin(region, ResidencyState::Loading).unwrap();
            (registry, token)
        };
        let (mut old, previous) = start();
        let (mut new, current) = start();
        assert_eq!(previous.generation, current.generation);
        assert_eq!(new.finish_load(previous, &[1]), Err(ResidencyError::Stale));
        assert_eq!(new.rollback(previous), Err(ResidencyError::Stale));
        old.finish_load(previous, &[1]).unwrap();
        new.finish_load(current, &[2]).unwrap();
        let previous = old.begin(region, ResidencyState::Unloading).unwrap();
        let current = new.begin(region, ResidencyState::Unloading).unwrap();
        assert_eq!(new.finish_unload(previous), Err(ResidencyError::Stale));
        assert_eq!(new.owner(2), Some(region));
        new.finish_unload(current).unwrap();
    }
    #[test]
    fn debug_pin_is_independent_of_camera_and_not_persisted() {
        let region = RegionId::new(1).unwrap();
        let mut registry = ResidencyRegistry::default();
        registry
            .register(region, AssetUid::new(1).unwrap())
            .unwrap();
        let token = registry.begin(region, ResidencyState::Loading).unwrap();
        registry.finish_load(token, &[]).unwrap();
        registry.pin(region, Pin::DebugObserver).unwrap();
        registry.pin(region, Pin::Observer).unwrap();
        registry.unpin(region, Pin::Observer);
        assert!(registry.has_pin(region, Pin::DebugObserver));
        assert!(registry.external_pins().is_empty());
        assert_eq!(
            registry.begin(region, ResidencyState::Unloading),
            Err(ResidencyError::Pinned)
        );
        registry.unpin(region, Pin::DebugObserver);
        assert!(registry.begin(region, ResidencyState::Unloading).is_ok());
    }
}
