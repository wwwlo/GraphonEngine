//! One simulation lifetime. The runtime supplies the canonical store, including
//! any domain indexes. No second entity table is built for host bindings.
use crate::{
    ChannelLodManager, EntityRepresentationManager, PersistentEntity, PersistentEntityId, RegionId,
    RepresentationPhase, ResidencyRegistry, SimulationEntityStore, SimulationEpoch,
    SubsystemCompletion, SubsystemError, SubsystemKey, SubsystemOperation,
    SubsystemRepresentations, SubsystemToken,
};

use crate::{SceneEntityError, SimulationObjectRegistration};

/// Restricts mutable access to scene lifecycle operations inside this module.
/// Domain-specific secondary indexes must only change through their owner.
pub struct SceneObjectsMut<'a, D: PersistentEntity>(&'a mut SimulationEntityStore<D>);
impl<'a, D: PersistentEntity> SceneObjectsMut<'a, D> {
    pub fn new(store: &'a mut SimulationEntityStore<D>) -> Self {
        Self(store)
    }
}

pub trait SimulationEntities {
    type Record: PersistentEntity;
    fn entities(&self) -> &SimulationEntityStore<Self::Record>;
    fn scene_objects_mut(&mut self) -> SceneObjectsMut<'_, Self::Record>;
}

impl<D: PersistentEntity> SimulationEntities for SimulationEntityStore<D> {
    type Record = D;
    fn entities(&self) -> &Self {
        self
    }
    fn scene_objects_mut(&mut self) -> SceneObjectsMut<'_, D> {
        SceneObjectsMut::new(self)
    }
}

/// The default runtime supports non-NPC worlds. A domain can supply an
/// indexed store and a bridge for its composite representations.
pub struct SimulationSystem<
    R: SimulationEntities = SimulationEntityStore,
    B = EntityRepresentationManager<RegionId>,
    N = (),
> {
    pub runtime: R,
    pub bridge: B,
    pub navigation: N,
    pub residency: ResidencyRegistry,
    pub channel_lod: ChannelLodManager,
    pub subsystems: SubsystemRepresentations<RegionId>,
}

impl<R: SimulationEntities, B: Default, N: Default> SimulationSystem<R, B, N> {
    /// Publish a single, fully resident scene or discard the entire partial load.
    pub fn for_scene(
        runtime: R,
        navigation: N,
        region: RegionId,
        scene: crate::AssetUid,
        nodes: &[u64],
    ) -> Result<Self, crate::ResidencyError> {
        let mut system = Self::new(runtime);
        system.navigation = navigation;
        system.residency.register(region, scene)?;
        let token = system
            .residency
            .begin(region, crate::ResidencyState::Loading)?;
        system.residency.finish_load(token, nodes)?;
        system.residency.pin(region, crate::Pin::Session)?;
        Ok(system)
    }

    pub fn new(runtime: R) -> Self {
        let residency = ResidencyRegistry::default();
        Self {
            runtime,
            bridge: B::default(),
            navigation: N::default(),
            channel_lod: ChannelLodManager::default(),
            subsystems: SubsystemRepresentations::with_epoch(residency.epoch(), 1024, 64),
            residency,
        }
    }
}

impl<R: SimulationEntities, B, N> SimulationSystem<R, B, N> {
    pub fn epoch(&self) -> SimulationEpoch {
        self.residency.epoch()
    }
    pub fn entities(&self) -> &SimulationEntityStore<R::Record> {
        self.runtime.entities()
    }

    pub fn register_resident_objects(
        &mut self,
        objects: Vec<SimulationObjectRegistration>,
    ) -> Result<Vec<PersistentEntityId>, SceneEntityError> {
        if objects
            .iter()
            .any(|(_, _, obj)| self.residency.owner(obj.node_uid) != Some(obj.region))
        {
            return Err(SceneEntityError::InvalidReference);
        }
        self.runtime
            .scene_objects_mut()
            .0
            .register_resident_objects(objects)
    }

    pub fn confirm_object_residency(
        &mut self,
        id: PersistentEntityId,
        resident: bool,
        transform: [f32; 16],
    ) -> Result<(), SceneEntityError> {
        if self.subsystems.in_flight(id) {
            return Err(SceneEntityError::InvalidLifecycle);
        }
        if resident {
            let state = self
                .entities()
                .object(id)
                .ok_or(SceneEntityError::MissingEntity)?
                .payload();
            if self.residency.owner(state.node_uid) != Some(state.region) {
                return Err(SceneEntityError::InvalidReference);
            }
        }
        self.runtime
            .scene_objects_mut()
            .0
            .confirm_object_residency(id, resident, transform)?;
        if !resident {
            self.subsystems.release_entity(id);
        }
        Ok(())
    }

    /// The host has committed the region transfer. Drop bindings scoped to the old region.
    pub fn relocate_objects(
        &mut self,
        from: RegionId,
        to: RegionId,
        updates: &[(PersistentEntityId, u64, [f32; 16])],
    ) -> Result<(), SceneEntityError> {
        for (id, _, _) in updates {
            let object = self
                .entities()
                .object(*id)
                .ok_or(SceneEntityError::MissingEntity)?;
            if self.subsystems.in_flight(*id)
                || self.residency.owner(object.payload().node_uid) != Some(to)
            {
                return Err(SceneEntityError::InvalidLifecycle);
            }
        }
        self.runtime
            .scene_objects_mut()
            .0
            .relocate_objects(from, to, updates)?;
        for (id, _, _) in updates {
            self.subsystems.release_entity(*id);
        }
        Ok(())
    }

    pub fn destroy_resident(
        &mut self,
        id: PersistentEntityId,
        transform: [f32; 16],
    ) -> Result<(), SceneEntityError> {
        if self.subsystems.in_flight(id) {
            return Err(SceneEntityError::InvalidLifecycle);
        }
        let (node, _, _) = self
            .resident_object(id)
            .map_err(|_| SceneEntityError::InvalidLifecycle)?;
        self.runtime
            .scene_objects_mut()
            .0
            .destroy_resident(id, transform)?;
        self.subsystems.release_entity(id);
        self.channel_lod.forget(id);
        self.residency.release_entity(node);
        Ok(())
    }

    pub fn resident_object(
        &self,
        id: PersistentEntityId,
    ) -> Result<(u64, RegionId, u64), SubsystemError> {
        let record = self
            .entities()
            .object(id)
            .ok_or(SubsystemError::InvalidState)?;
        let object = record.payload();
        if !record.lifecycle().existence().is_alive()
            || record.lifecycle().representation() != RepresentationPhase::Attached
            || self.residency.owner(object.node_uid) != Some(object.region)
        {
            return Err(SubsystemError::InvalidState);
        }
        Ok((object.node_uid, object.region, record.generation()))
    }

    pub fn request_representation(
        &mut self,
        key: SubsystemKey,
        operation: SubsystemOperation,
        generation: u64,
        priority: i32,
    ) -> Result<SubsystemToken, SubsystemError> {
        if self.resident_object(key.entity)?.2 != generation {
            return Err(SubsystemError::Stale);
        }
        self.subsystems
            .request(key, operation, generation, priority)
    }

    pub fn complete_representation(
        &mut self,
        token: SubsystemToken,
        result: SubsystemCompletion<RegionId>,
    ) -> Result<(), SubsystemError> {
        // Retire dispatched work even if its owner disappeared during the host operation.
        let generation = self
            .resident_object(token.key.entity)
            .ok()
            .map(|(_, _, generation)| generation);
        self.subsystems
            .complete_for_owner(token, generation, result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        AssetUid, EntityBinding, ResidencyState, SimulationChannel, SimulationEntityKind,
        SimulationObjectState, SimulationProfile,
    };

    #[test]
    fn standalone_scene_owns_nodes_without_a_gameplay_runtime() {
        let region = RegionId::new(1).unwrap();
        let scene = AssetUid::new(3).unwrap();
        let system: SimulationSystem =
            SimulationSystem::for_scene(SimulationEntityStore::default(), (), region, scene, &[41])
                .unwrap();
        assert_eq!(system.residency.owner(41), Some(region));
        assert_eq!(system.residency.scene(region), Some(scene));
        assert!(system.residency.has_pin(region, crate::Pin::Session));
    }

    fn scene() -> (SimulationSystem, SubsystemKey, u64) {
        let mut system: SimulationSystem = SimulationSystem::new(SimulationEntityStore::default());
        let region = RegionId::new(1).unwrap();
        system
            .residency
            .register(region, AssetUid::new(3).unwrap())
            .unwrap();
        let load = system
            .residency
            .begin(region, ResidencyState::Loading)
            .unwrap();
        system.residency.finish_load(load, &[41]).unwrap();
        let entity = system
            .register_resident_objects(vec![(
                SimulationEntityKind::Procedural,
                SimulationProfile::default(),
                SimulationObjectState {
                    node_uid: 41,
                    region,
                    transform: [0.; 16],
                },
            )])
            .unwrap()[0];
        let generation = system.resident_object(entity).unwrap().2;
        (
            system,
            SubsystemKey {
                entity,
                channel: SimulationChannel::Rendering,
            },
            generation,
        )
    }

    #[test]
    fn procedural_owner_rejects_stale_requests_and_cross_session_callbacks() {
        let (mut old, key, generation) = scene();
        let (mut current, _, _) = scene();
        assert_ne!(old.epoch(), current.epoch());
        assert_eq!(current.epoch(), current.subsystems.epoch());
        let attach = SubsystemOperation::Attach;
        assert_eq!(
            current.request_representation(key, attach, generation + 1, 0),
            Err(SubsystemError::Stale)
        );
        let issue = |system: &mut SimulationSystem| {
            let token = system
                .request_representation(key, attach, generation, 0)
                .unwrap();
            assert_eq!(system.subsystems.dispatch(1), [token]);
            token
        };
        let stale = issue(&mut old);
        let valid = issue(&mut current);
        let result = || SubsystemCompletion::Attached {
            binding: EntityBinding {
                root: 41,
                entities: vec![41],
            },
            region: RegionId::new(1).unwrap(),
        };
        assert_eq!(
            current.complete_representation(stale, result()),
            Err(SubsystemError::Stale)
        );
        assert_eq!(current.subsystems.pending(key), Some(valid));
        assert!(current.destroy_resident(key.entity, [0.; 16]).is_err());
        assert_eq!(current.subsystems.pending(key), Some(valid));
        current.complete_representation(valid, result()).unwrap();
        assert_eq!(current.subsystems.active(key).unwrap().binding.root, 41);
        assert!(current
            .destroy_resident(key.entity, [f32::NAN; 16])
            .is_err());
        assert!(current.subsystems.active(key).is_some());
        current.destroy_resident(key.entity, [0.; 16]).unwrap();
        assert!(current.subsystems.active(key).is_none());
        assert_eq!(current.residency.owner(41), None);
        assert!(current.entities().object_for_node(41).is_none());
        old.residency.release_entity(41);
        assert_eq!(
            old.complete_representation(stale, result()),
            Err(SubsystemError::Stale)
        );
        assert_eq!(old.subsystems.pending_count(), 0);
        assert!(old.subsystems.active(key).is_none());
    }
}
