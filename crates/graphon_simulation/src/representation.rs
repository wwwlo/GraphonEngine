use crate::PersistentEntityId;
use std::collections::{BTreeMap, BTreeSet};

/// Runtime-only handles. No serialization or persistent payload ownership.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EntityBinding {
    pub root: u64,
    pub entities: Vec<u64>,
}
#[derive(Clone, Debug)]
pub struct ActiveRepresentation<R> {
    pub binding: EntityBinding,
    pub region: R,
    pub generation: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RepresentationError {
    Duplicate,
    InvalidBinding,
    Stale,
}

/// Single owner for every live representation handle. The host owns the
/// actual physics/render/animation objects and confirms creation/destruction.
pub struct EntityRepresentationManager<R> {
    active: BTreeMap<PersistentEntityId, ActiveRepresentation<R>>,
    reverse: BTreeMap<u64, PersistentEntityId>,
}
impl<R> Default for EntityRepresentationManager<R> {
    fn default() -> Self {
        Self {
            active: BTreeMap::new(),
            reverse: BTreeMap::new(),
        }
    }
}
impl<R: Copy> EntityRepresentationManager<R> {
    pub fn len(&self) -> usize {
        self.active.len()
    }
    pub fn is_empty(&self) -> bool {
        self.active.is_empty()
    }
    pub fn entities(&self) -> impl Iterator<Item = PersistentEntityId> + '_ {
        self.active.keys().copied()
    }
    pub fn get(&self, id: PersistentEntityId) -> Option<&ActiveRepresentation<R>> {
        self.active.get(&id)
    }
    pub fn owner(&self, handle: u64) -> Option<PersistentEntityId> {
        self.reverse.get(&handle).copied()
    }
    pub fn validate(
        &self,
        id: PersistentEntityId,
        binding: &EntityBinding,
        generation: u64,
    ) -> Result<(), RepresentationError> {
        if self.active.contains_key(&id) {
            return Err(RepresentationError::Duplicate);
        }
        if generation == 0 {
            return Err(RepresentationError::Stale);
        }
        let unique: BTreeSet<_> = binding.entities.iter().copied().collect();
        if binding.root == 0
            || !unique.contains(&binding.root)
            || unique.len() != binding.entities.len()
            || unique
                .iter()
                .any(|e| *e == 0 || self.reverse.contains_key(e))
        {
            return Err(RepresentationError::InvalidBinding);
        }
        Ok(())
    }
    pub fn attach(
        &mut self,
        id: PersistentEntityId,
        binding: EntityBinding,
        region: R,
        generation: u64,
    ) -> Result<(), RepresentationError> {
        self.validate(id, &binding, generation)?;
        for handle in &binding.entities {
            self.reverse.insert(*handle, id);
        }
        self.active.insert(
            id,
            ActiveRepresentation {
                binding,
                region,
                generation,
            },
        );
        Ok(())
    }
    pub fn detach(
        &mut self,
        id: PersistentEntityId,
        generation: u64,
    ) -> Result<ActiveRepresentation<R>, RepresentationError> {
        if self.get(id).is_none_or(|a| a.generation != generation) {
            return Err(RepresentationError::Stale);
        }
        let active = self.active.remove(&id).expect("validated representation");
        for handle in &active.binding.entities {
            self.reverse.remove(handle);
        }
        Ok(active)
    }
    /// Rollback of a failed detach still consumes a lifecycle generation.
    pub fn refresh_generation(
        &mut self,
        id: PersistentEntityId,
        old: u64,
        new: u64,
    ) -> Result<(), RepresentationError> {
        let active = self.active.get_mut(&id).ok_or(RepresentationError::Stale)?;
        if active.generation != old || new <= old {
            return Err(RepresentationError::Stale);
        }
        active.generation = new;
        Ok(())
    }
    /// Child destruction does not remove the root representation or its owner.
    pub fn forget_child(&mut self, handle: u64) -> bool {
        let Some(id) = self.owner(handle) else {
            return false;
        };
        let active = self.active.get_mut(&id).expect("reverse index");
        if active.binding.root == handle {
            return false;
        }
        active.binding.entities.retain(|e| *e != handle);
        self.reverse.remove(&handle);
        true
    }
}
