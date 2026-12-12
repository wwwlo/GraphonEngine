//! Independent runtime-only subsystem bindings; host owns actual resources.
use crate::{
    EntityBinding, EntityRepresentationManager, PersistentEntityId, RepresentationError,
    SimulationChannel,
};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct SubsystemKey {
    pub entity: PersistentEntityId,
    pub channel: SimulationChannel,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubsystemOperation {
    Attach,
    Detach,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SubsystemToken {
    pub key: SubsystemKey,
    pub operation: SubsystemOperation,
    pub owner_generation: u64,
    sequence: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubsystemError {
    Busy,
    Capacity,
    Exhausted,
    InvalidState,
    Stale,
    Binding(RepresentationError),
}
#[derive(Clone, Copy, Debug)]
struct Request {
    token: SubsystemToken,
    priority: i32,
    dispatched: bool,
}
pub enum SubsystemCompletion<R> {
    Attached { binding: EntityBinding, region: R },
    Detached,
    Failed,
}

/// Each channel has an independent handle namespace and ownership map.
/// A scene node may legitimately be represented by several subsystems.
pub struct SubsystemRepresentations<R> {
    channels: BTreeMap<SimulationChannel, EntityRepresentationManager<R>>,
    pending: BTreeMap<SubsystemKey, Request>,
    next_sequence: u64,
    max_pending: usize,
    max_in_flight: usize,
}
impl<R: Copy> SubsystemRepresentations<R> {
    pub fn new(max_pending: usize, max_in_flight: usize) -> Self {
        Self {
            channels: BTreeMap::new(),
            pending: BTreeMap::new(),
            next_sequence: 1,
            max_pending,
            max_in_flight,
        }
    }
    pub fn active(&self, key: SubsystemKey) -> Option<&crate::ActiveRepresentation<R>> {
        self.channels.get(&key.channel)?.get(key.entity)
    }
    pub fn owner(&self, channel: SimulationChannel, handle: u64) -> Option<PersistentEntityId> {
        self.channels.get(&channel)?.owner(handle)
    }
    /// Adopt an already existing host resource, without scheduling creation.
    /// Used when a subsystem is first brought under LOD management.
    pub fn adopt(
        &mut self,
        key: SubsystemKey,
        binding: EntityBinding,
        region: R,
    ) -> Result<(), SubsystemError> {
        if self.pending.contains_key(&key) {
            return Err(SubsystemError::Busy);
        }
        let sequence = self.next_sequence;
        let next = sequence.checked_add(1).ok_or(SubsystemError::Exhausted)?;
        self.channels
            .entry(key.channel)
            .or_default()
            .attach(key.entity, binding, region, sequence)
            .map_err(SubsystemError::Binding)?;
        self.next_sequence = next;
        Ok(())
    }
    /// Drop runtime bookkeeping after the owner has externally retired or
    /// invalidated a binding (scene teardown/region transfer). This is not a
    /// resource destruction operation. Never discard an in-flight request.
    pub fn forget_binding(&mut self, key: SubsystemKey) -> Result<(), SubsystemError> {
        if self.pending.get(&key).is_some_and(|r| r.dispatched) {
            return Err(SubsystemError::Busy);
        }
        self.pending.remove(&key);
        if let Some(generation) = self.active(key).map(|a| a.generation) {
            self.channels
                .get_mut(&key.channel)
                .expect("known channel")
                .detach(key.entity, generation)
                .map_err(SubsystemError::Binding)?;
        }
        Ok(())
    }
    pub fn pending(&self, key: SubsystemKey) -> Option<SubsystemToken> {
        self.pending.get(&key).map(|r| r.token)
    }
    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }
    pub fn in_flight_count(&self) -> usize {
        self.pending.values().filter(|r| r.dispatched).count()
    }
    pub fn request(
        &mut self,
        key: SubsystemKey,
        operation: SubsystemOperation,
        owner_generation: u64,
        priority: i32,
    ) -> Result<SubsystemToken, SubsystemError> {
        if self.pending.contains_key(&key) {
            return Err(SubsystemError::Busy);
        }
        if self.active(key).is_some() != (operation == SubsystemOperation::Detach) {
            return Err(SubsystemError::InvalidState);
        }
        if self.pending.len() >= self.max_pending {
            return Err(SubsystemError::Capacity);
        }
        let sequence = self.next_sequence;
        self.next_sequence = sequence.checked_add(1).ok_or(SubsystemError::Exhausted)?;
        let token = SubsystemToken {
            key,
            operation,
            owner_generation,
            sequence,
        };
        self.pending.insert(
            key,
            Request {
                token,
                priority,
                dispatched: false,
            },
        );
        Ok(token)
    }
    /// Retirements precede allocations, then priority, then stable key order.
    /// No more than the supplied budget or the remaining in-flight capacity.
    pub fn dispatch(&mut self, budget: usize) -> Vec<SubsystemToken> {
        self.dispatch_where(budget, |_| true)
    }

    /// Dispatch only operations supported by the current host phase.
    /// Other queued operations remain cancellable and consume no flight slots.
    pub fn dispatch_where(
        &mut self,
        budget: usize,
        accepts: impl Fn(SubsystemKey) -> bool,
    ) -> Vec<SubsystemToken> {
        let limit = budget.min(self.max_in_flight.saturating_sub(self.in_flight_count()));
        if limit == 0 {
            return Vec::new();
        }
        let mut queued: Vec<_> = self
            .pending
            .values()
            .filter(|r| !r.dispatched && accepts(r.token.key))
            .copied()
            .collect();
        queued.sort_unstable_by_key(|r| {
            (
                r.token.operation != SubsystemOperation::Detach,
                std::cmp::Reverse(r.priority),
                r.token.key,
            )
        });
        queued.truncate(limit);
        queued
            .into_iter()
            .map(|r| {
                self.pending
                    .get_mut(&r.token.key)
                    .expect("queued request")
                    .dispatched = true;
                r.token
            })
            .collect()
    }
    /// A dispatched operation must acknowledge or roll back its own resources.
    pub fn cancel_queued(&mut self, token: SubsystemToken) -> Result<(), SubsystemError> {
        let request = self.pending.get(&token.key).ok_or(SubsystemError::Stale)?;
        if request.token != token {
            return Err(SubsystemError::Stale);
        }
        if request.dispatched {
            return Err(SubsystemError::Busy);
        }
        self.pending.remove(&token.key);
        Ok(())
    }
    /// Failure preserves prior bindings. Invalid/stale completion requires
    /// host rollback; it never changes the active map.
    pub fn complete(
        &mut self,
        token: SubsystemToken,
        current_owner_generation: u64,
        result: SubsystemCompletion<R>,
    ) -> Result<(), SubsystemError> {
        let request = self.pending.get(&token.key).ok_or(SubsystemError::Stale)?;
        if request.token != token || !request.dispatched {
            return Err(SubsystemError::Stale);
        }
        self.pending.remove(&token.key);
        if token.owner_generation != current_owner_generation {
            return Err(SubsystemError::Stale);
        }
        let key = token.key;
        match (token.operation, result) {
            (_, SubsystemCompletion::Failed) => Ok(()),
            (SubsystemOperation::Attach, SubsystemCompletion::Attached { binding, region }) => self
                .channels
                .entry(key.channel)
                .or_default()
                .attach(key.entity, binding, region, token.sequence)
                .map_err(SubsystemError::Binding),
            (SubsystemOperation::Detach, SubsystemCompletion::Detached) => {
                let generation = self
                    .active(key)
                    .ok_or(SubsystemError::InvalidState)?
                    .generation;
                self.channels
                    .get_mut(&key.channel)
                    .expect("active channel")
                    .detach(key.entity, generation)
                    .map(|_| ())
                    .map_err(SubsystemError::Binding)
            }
            _ => Err(SubsystemError::InvalidState),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn key(entity: u64, channel: SimulationChannel) -> SubsystemKey {
        SubsystemKey {
            entity: PersistentEntityId::new(entity).unwrap(),
            channel,
        }
    }
    fn attached(handle: u64) -> SubsystemCompletion<u32> {
        SubsystemCompletion::Attached {
            binding: EntityBinding {
                root: handle,
                entities: vec![handle],
            },
            region: 1,
        }
    }
    #[test]
    fn independent_channels_and_bounded_dispatch() {
        use SimulationChannel::*;
        let mut m = SubsystemRepresentations::new(7, 2);
        let channels = [
            Physics, Animation, Rendering, Audio, Behavior, Navigation, Perception,
        ];
        let tokens: Vec<_> = channels
            .into_iter()
            .map(|c| {
                m.request(key(1, c), SubsystemOperation::Attach, 1, 0)
                    .unwrap()
            })
            .collect();
        assert_eq!(
            m.request(key(2, Physics), SubsystemOperation::Attach, 1, 0),
            Err(SubsystemError::Capacity)
        );
        assert_eq!(
            m.complete(tokens[0], 1, attached(10)),
            Err(SubsystemError::Stale)
        );
        for _ in 0..7 {
            let jobs = m.dispatch(1);
            assert_eq!(jobs.len(), 1);
            m.complete(jobs[0], 1, attached(10)).unwrap();
        }
        for c in channels {
            assert_eq!(m.owner(c, 10), Some(key(1, c).entity));
        }
        let p = key(1, Physics);
        let token = m.request(p, SubsystemOperation::Detach, 1, 0).unwrap();
        assert_eq!(m.dispatch(10), vec![token]);
        m.complete(token, 1, SubsystemCompletion::Detached).unwrap();
        assert!(m.active(p).is_none());
        for c in channels.into_iter().filter(|c| *c != Physics) {
            assert!(m.active(key(1, c)).is_some());
        }
    }
    #[test]
    fn failures_and_stale_acknowledgements_preserve_bindings() {
        use SimulationChannel::*;
        let mut m = SubsystemRepresentations::new(5, 1);
        let a = key(1, Rendering);
        let first = m.request(a, SubsystemOperation::Attach, 1, 0).unwrap();
        assert_eq!(m.dispatch(5), vec![first]);
        assert_eq!(m.cancel_queued(first), Err(SubsystemError::Busy));
        assert!(m.dispatch(5).is_empty());
        assert_eq!(
            m.complete(first, 2, attached(20)),
            Err(SubsystemError::Stale)
        );
        assert!(m.active(a).is_none());
        let next = m.request(a, SubsystemOperation::Attach, 2, 0).unwrap();
        assert_eq!(m.dispatch(1), vec![next]);
        assert_eq!(
            m.complete(first, 2, attached(20)),
            Err(SubsystemError::Stale)
        );
        m.complete(next, 2, attached(20)).unwrap();
        let other = m
            .request(key(2, Rendering), SubsystemOperation::Attach, 1, 100)
            .unwrap();
        let detach = m.request(a, SubsystemOperation::Detach, 2, -100).unwrap();
        assert_eq!(m.dispatch(1), vec![detach]);
        m.complete(detach, 2, SubsystemCompletion::Failed).unwrap();
        assert!(m.active(a).is_some());
        assert_eq!(m.dispatch(1), vec![other]);
        assert_eq!(
            m.complete(other, 1, attached(20)),
            Err(SubsystemError::Binding(RepresentationError::InvalidBinding))
        );
        assert_eq!(m.owner(Rendering, 20), Some(a.entity));
        let queued = m
            .request(key(3, Audio), SubsystemOperation::Attach, 1, 0)
            .unwrap();
        m.cancel_queued(queued).unwrap();
        assert!(m.dispatch(1).is_empty());
    }
}

#[cfg(test)]
mod host_phase_tests {
    use super::*;
    #[test]
    fn dispatch_where_preserves_other_host_requests_and_shared_capacity() {
        let mut m = SubsystemRepresentations::<u32>::new(4, 1);
        let id = PersistentEntityId::new(1).unwrap();
        let audio = SubsystemKey {
            entity: id,
            channel: SimulationChannel::Audio,
        };
        let physics = SubsystemKey {
            entity: id,
            channel: SimulationChannel::Physics,
        };
        let a = m
            .request(audio, SubsystemOperation::Attach, 1, 100)
            .unwrap();
        let p = m
            .request(physics, SubsystemOperation::Attach, 1, 0)
            .unwrap();
        assert_eq!(
            m.dispatch_where(2, |k| k.channel != SimulationChannel::Audio),
            vec![p]
        );
        assert!(m
            .dispatch_where(2, |k| k.channel == SimulationChannel::Audio)
            .is_empty());
        m.complete(p, 1, SubsystemCompletion::Failed).unwrap();
        assert_eq!(
            m.dispatch_where(2, |k| k.channel == SimulationChannel::Audio),
            vec![a]
        );
        m.complete(a, 1, SubsystemCompletion::Failed).unwrap();
        assert_eq!(m.pending_count(), 0);
    }
}
