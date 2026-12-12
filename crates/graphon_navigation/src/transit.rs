//! Persistent travel scheduling and transactional portal admission.
use crate::{NavigationError, NavigationGraph, OfflineTravel, PortalId, TravelStatus};
use graphon_simulation::{PersistentEntityId, SimulationTick};
use std::collections::{BTreeMap, BTreeSet};

/// At most one wakeup per persistent entity. Logical time is independent of render frames.
#[derive(Clone, Debug, Default)]
pub struct TransitScheduler {
    due: BTreeMap<(SimulationTick, PersistentEntityId), ()>,
    at: BTreeMap<PersistentEntityId, SimulationTick>,
}
impl TransitScheduler {
    pub fn cancel(&mut self, id: PersistentEntityId) {
        if let Some(t) = self.at.remove(&id) {
            self.due.remove(&(t, id));
        }
    }
    pub fn queue(&mut self, id: PersistentEntityId, tick: SimulationTick) {
        self.cancel(id);
        self.at.insert(id, tick);
        self.due.insert((tick, id), ());
    }
    pub fn deadline(&self, id: PersistentEntityId) -> Option<SimulationTick> {
        self.at.get(&id).copied()
    }
    pub fn checkpoints(&self) -> impl Iterator<Item = (PersistentEntityId, SimulationTick)> + '_ {
        self.at.iter().map(|(id, t)| (*id, *t))
    }
    pub fn oldest_due_age(&self, tick: SimulationTick) -> u64 {
        self.due
            .keys()
            .next()
            .map_or(0, |(due, _)| tick.get().saturating_sub(due.get()))
    }
    pub fn ready(
        &self,
        tick: SimulationTick,
        travel: &BTreeMap<PersistentEntityId, OfflineTravel>,
        dirty: impl IntoIterator<Item = PersistentEntityId>,
        topology_changed: bool,
    ) -> Vec<PersistentEntityId> {
        let mut ids: BTreeSet<_> = self
            .due
            .range(..=(tick, PersistentEntityId::new(u64::MAX).unwrap()))
            .map(|((_, id), _)| *id)
            .collect();
        ids.extend(dirty.into_iter().filter(|id| travel.contains_key(id)));
        if topology_changed {
            ids.extend(travel.keys().copied());
        }
        let mut ids: Vec<_> = ids.into_iter().collect();
        ids.sort_by_key(|id| {
            (
                travel
                    .get(id)
                    .is_none_or(|t| t.status != TravelStatus::Waiting),
                travel.get(id).and_then(|t| t.wait_since).unwrap_or(tick),
                *id,
            )
        });
        ids
    }
}
/// All travel state and topology are owned by one shared runtime, not an NPC subsystem.
#[derive(Clone, Debug, Default)]
pub struct NavigationSystem {
    pub graph: NavigationGraph,
    pub travel: BTreeMap<PersistentEntityId, OfflineTravel>,
    pub scheduler: TransitScheduler,
    pub topology_seen: u64,
    pub portal_capacity: BTreeMap<PortalId, u32>,
}
impl From<NavigationGraph> for NavigationSystem {
    fn from(graph: NavigationGraph) -> Self {
        Self {
            graph,
            ..Self::default()
        }
    }
}
impl std::ops::Deref for NavigationSystem {
    type Target = NavigationGraph;
    fn deref(&self) -> &NavigationGraph {
        &self.graph
    }
}
impl std::ops::DerefMut for NavigationSystem {
    fn deref_mut(&mut self) -> &mut NavigationGraph {
        &mut self.graph
    }
}
impl NavigationSystem {
    pub fn from_definitions(
        regions: Vec<crate::RegionDefinition>,
        portals: Vec<crate::Portal>,
    ) -> Result<Self, NavigationError> {
        Ok(NavigationGraph::from_definitions(regions, portals)?.into())
    }
    pub fn set_capacity(&mut self, id: PortalId, capacity: u32) -> Result<(), NavigationError> {
        if self.graph.portal(id).is_none() {
            return Err(NavigationError::InvalidEdge);
        }
        self.portal_capacity.insert(id, capacity);
        Ok(())
    }
}
/// Admission reservations for one logical tick. Failed authoritative commits roll back slots.
#[derive(Default)]
pub struct PortalAdmission {
    admitted: BTreeMap<PortalId, u32>,
}
impl PortalAdmission {
    pub fn try_reserve(
        &mut self,
        capacity: &BTreeMap<PortalId, u32>,
        portal: PortalId,
        claims: &mut Vec<PortalId>,
    ) -> bool {
        if let Some(limit) = capacity.get(&portal) {
            let used = self.admitted.entry(portal).or_default();
            if *used >= *limit {
                return false;
            }
            *used += 1;
            claims.push(portal);
        }
        true
    }
    pub fn rollback(&mut self, claims: impl IntoIterator<Item = PortalId>) {
        for portal in claims {
            if let Some(n) = self.admitted.get_mut(&portal) {
                *n = n.saturating_sub(1);
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AssetUid, Portal, RegionDefinition, RegionId};
    fn id(n: u64) -> PersistentEntityId {
        PersistentEntityId::new(n).unwrap()
    }
    fn region(n: u64) -> RegionId {
        RegionId::new(n).unwrap()
    }
    #[test]
    fn queue_and_admission_are_stable_across_non_npc_entities() {
        let portal = PortalId::new(1).unwrap();
        let mut nav = NavigationSystem::from_definitions(
            vec![
                RegionDefinition {
                    id: region(1),
                    scene: AssetUid::new(101).unwrap(),
                },
                RegionDefinition {
                    id: region(2),
                    scene: AssetUid::new(102).unwrap(),
                },
            ],
            vec![Portal {
                id: portal,
                from: region(1),
                to: region(2),
                exit: [0.; 3],
                entry: [1., 0., 0.],
                travel_ticks: 10,
                allowed_classes: 1,
                danger_cost: 0,
                open: true,
            }],
        )
        .unwrap();
        let route = nav.route(region(1), region(2), 0, 0).unwrap();
        let tick = SimulationTick::new(20);
        for n in 1..=3 {
            let mut travel = OfflineTravel::new(id(n), route.clone(), SimulationTick::ZERO, 0, 0);
            if n > 1 {
                travel.status = TravelStatus::Waiting;
                travel.wait_since = Some(SimulationTick::new(10 - n));
            }
            nav.travel.insert(id(n), travel);
            nav.scheduler.queue(id(n), tick);
        }
        // Oldest waiter first; moving entity cannot bypass it.
        assert_eq!(
            nav.scheduler.ready(tick, &nav.travel, [], false),
            vec![id(3), id(2), id(1)]
        );
        nav.scheduler.queue(id(1), SimulationTick::new(21));
        assert_eq!(
            nav.scheduler.ready(tick, &nav.travel, [], false),
            vec![id(3), id(2)]
        );
        nav.scheduler.cancel(id(2));
        assert_eq!(nav.scheduler.checkpoints().count(), 2);
        nav.set_capacity(portal, 1).unwrap();
        let mut admissions = PortalAdmission::default();
        let mut a = vec![];
        let mut b = vec![];
        assert!(admissions.try_reserve(&nav.portal_capacity, portal, &mut a));
        assert!(!admissions.try_reserve(&nav.portal_capacity, portal, &mut b));
        admissions.rollback(a);
        assert!(admissions.try_reserve(&nav.portal_capacity, portal, &mut b));
        assert!(!admissions.try_reserve(&nav.portal_capacity, portal, &mut vec![]));
    }
}
