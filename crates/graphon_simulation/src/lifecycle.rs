use serde::{Deserialize, Serialize};

/// Persistent existence is independent of scene representation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PersistentLife {
    #[default]
    Alive,
    Dead,
    Removed,
}
impl PersistentLife {
    pub fn is_alive(self) -> bool {
        self == Self::Alive
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RepresentationPhase {
    #[default]
    Absent,
    Attaching,
    Attached,
    Detaching,
}
/// Compatibility projection for old checkpoints and domain adapters.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LifeState {
    Unmaterialized,
    Activating,
    Active,
    Deactivating,
    Dead,
    Removed,
}
impl LifeState {
    pub fn is_alive(self) -> bool {
        !matches!(self, Self::Dead | Self::Removed)
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "LifeState", into = "LifeState")]
pub struct EntityLifecycle {
    existence: PersistentLife,
    representation: RepresentationPhase,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LifecycleError {
    InvalidTransition,
    StaleTransition,
    Exhausted,
}
impl EntityLifecycle {
    pub fn existence(self) -> PersistentLife {
        self.existence
    }
    pub fn representation(self) -> RepresentationPhase {
        self.representation
    }
    pub fn legacy(self) -> LifeState {
        self.into()
    }
    pub fn begin(
        &mut self,
        generation: &mut u64,
        phase: RepresentationPhase,
    ) -> Result<(), LifecycleError> {
        if !self.existence.is_alive()
            || !matches!(
                (self.representation, phase),
                (RepresentationPhase::Absent, RepresentationPhase::Attaching)
                    | (
                        RepresentationPhase::Attached,
                        RepresentationPhase::Detaching
                    )
            )
        {
            return Err(LifecycleError::InvalidTransition);
        }
        let next = generation.checked_add(1).ok_or(LifecycleError::Exhausted)?;
        self.representation = phase;
        *generation = next;
        Ok(())
    }
    pub fn finish(
        &mut self,
        generation: u64,
        expected_generation: u64,
        phase: RepresentationPhase,
        success: bool,
    ) -> Result<(), LifecycleError> {
        if generation != expected_generation
            || self.representation != phase
            || !self.existence.is_alive()
        {
            return Err(LifecycleError::StaleTransition);
        }
        self.representation =
            match (phase, success) {
                (RepresentationPhase::Attaching, true)
                | (RepresentationPhase::Detaching, false) => RepresentationPhase::Attached,
                (RepresentationPhase::Attaching, false)
                | (RepresentationPhase::Detaching, true) => RepresentationPhase::Absent,
                _ => return Err(LifecycleError::InvalidTransition),
            };
        Ok(())
    }
    /// Invalidate outstanding transitions; the host retires any attached handles.
    pub fn terminate(&mut self, state: PersistentLife) -> Result<(), LifecycleError> {
        if !matches!(
            (self.existence, state),
            (
                PersistentLife::Alive,
                PersistentLife::Dead | PersistentLife::Removed
            ) | (PersistentLife::Dead, PersistentLife::Removed)
        ) {
            return Err(LifecycleError::InvalidTransition);
        }
        self.existence = state;
        self.representation = RepresentationPhase::Absent;
        Ok(())
    }
}
impl From<LifeState> for EntityLifecycle {
    fn from(state: LifeState) -> Self {
        use LifeState::*;
        let (existence, representation) = match state {
            Unmaterialized => (PersistentLife::Alive, RepresentationPhase::Absent),
            Activating => (PersistentLife::Alive, RepresentationPhase::Attaching),
            Active => (PersistentLife::Alive, RepresentationPhase::Attached),
            Deactivating => (PersistentLife::Alive, RepresentationPhase::Detaching),
            Dead => (PersistentLife::Dead, RepresentationPhase::Absent),
            Removed => (PersistentLife::Removed, RepresentationPhase::Absent),
        };
        Self {
            existence,
            representation,
        }
    }
}
impl From<EntityLifecycle> for LifeState {
    fn from(state: EntityLifecycle) -> Self {
        match state.existence {
            PersistentLife::Dead => Self::Dead,
            PersistentLife::Removed => Self::Removed,
            PersistentLife::Alive => match state.representation {
                RepresentationPhase::Absent => Self::Unmaterialized,
                RepresentationPhase::Attaching => Self::Activating,
                RepresentationPhase::Attached => Self::Active,
                RepresentationPhase::Detaching => Self::Deactivating,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::*;
    #[derive(Clone, Debug)]
    struct Vehicle {
        id: PersistentEntityId,
        life: EntityLifecycle,
        fuel: u32,
    }
    impl PersistentEntity for Vehicle {
        fn persistent_id(&self) -> PersistentEntityId {
            self.id
        }
        fn lifecycle(&self) -> EntityLifecycle {
            self.life
        }
        fn simulation_profile(&self) -> SimulationProfile {
            SimulationProfile::default()
        }
    }
    #[test]
    fn non_npc_registry_representation_and_tombstone() {
        let mut registry = PersistentEntityRegistry::<Vehicle>::default();
        let id = registry.allocate_id().unwrap();
        let mut vehicle = Vehicle {
            id,
            life: EntityLifecycle::default(),
            fuel: 80,
        };
        registry.register(vehicle.clone()).unwrap();
        assert_eq!(
            registry.register(vehicle.clone()),
            Err(EntityRegistryError::Duplicate)
        );
        let mut representations = EntityRepresentationManager::<u64>::default();
        let mut generation = 0;
        for handle in 1..=100 {
            vehicle
                .life
                .begin(&mut generation, RepresentationPhase::Attaching)
                .unwrap();
            vehicle
                .life
                .finish(generation, generation, RepresentationPhase::Attaching, true)
                .unwrap();
            registry.replace(vehicle.clone()).unwrap();
            representations
                .attach(
                    id,
                    EntityBinding {
                        root: handle,
                        entities: vec![handle],
                    },
                    1,
                    generation,
                )
                .unwrap();
            assert_eq!(representations.owner(handle), Some(id));
            assert_eq!(
                representations.detach(id, generation - 1).unwrap_err(),
                RepresentationError::Stale
            );
            let attached = generation;
            vehicle
                .life
                .begin(&mut generation, RepresentationPhase::Detaching)
                .unwrap();
            vehicle
                .life
                .finish(generation, generation, RepresentationPhase::Detaching, true)
                .unwrap();
            representations.detach(id, attached).unwrap();
            registry.replace(vehicle.clone()).unwrap();
            assert_eq!(registry[&id].fuel, 80);
            assert!(registry[&id].life.existence().is_alive());
        }
        let live = vehicle.clone();
        vehicle.life.terminate(PersistentLife::Removed).unwrap();
        registry.replace(vehicle.clone()).unwrap();
        assert_eq!(
            registry.replace(live),
            Err(EntityRegistryError::InvalidLifecycle)
        );
        assert!(registry.allocate_id().unwrap() > id);
        let restored =
            PersistentEntityRegistry::restore(registry.next_id(), registry.values().cloned())
                .unwrap();
        assert_eq!(restored[&id].life.existence(), PersistentLife::Removed);
    }
    #[test]
    fn stale_tokens_rollback_and_old_yaml() {
        let mut life = EntityLifecycle::default();
        let mut generation = 0;
        life.begin(&mut generation, RepresentationPhase::Attaching)
            .unwrap();
        life.finish(
            generation,
            generation,
            RepresentationPhase::Attaching,
            false,
        )
        .unwrap();
        life.begin(&mut generation, RepresentationPhase::Attaching)
            .unwrap();
        assert_eq!(
            life.finish(
                generation,
                generation - 1,
                RepresentationPhase::Attaching,
                true
            ),
            Err(LifecycleError::StaleTransition)
        );
        life.finish(generation, generation, RepresentationPhase::Attaching, true)
            .unwrap();
        life.begin(&mut generation, RepresentationPhase::Detaching)
            .unwrap();
        life.finish(
            generation,
            generation,
            RepresentationPhase::Detaching,
            false,
        )
        .unwrap();
        assert_eq!(life.representation(), RepresentationPhase::Attached);
        for old in [
            LifeState::Unmaterialized,
            LifeState::Activating,
            LifeState::Active,
            LifeState::Deactivating,
            LifeState::Dead,
            LifeState::Removed,
        ] {
            let yaml = serde_yaml_ng::to_string(&old).unwrap();
            let state: EntityLifecycle = serde_yaml_ng::from_str(&yaml).unwrap();
            assert_eq!(state.legacy(), old);
            assert_eq!(serde_yaml_ng::to_string(&state).unwrap(), yaml);
        }
    }
}
