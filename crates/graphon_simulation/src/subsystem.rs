//! Independent runtime-only subsystem bindings; host owns actual resources.
use crate::{
    EntityBinding, EntityRepresentationManager, PersistentEntityId, RepresentationError,
    SimulationChannel, SimulationEpoch,
};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct SubsystemKey {
    pub entity: PersistentEntityId,
    pub channel: SimulationChannel,
}
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RepresentationFailure {
    pub entity: PersistentEntityId,
    pub channel: SimulationChannel,
    pub generation: u64,
    pub operation: SubsystemOperation,
    pub reason: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SubsystemOperation {
    Attach,
    Detach,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SubsystemToken {
    pub epoch: SimulationEpoch,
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
    InvalidBudget,
}

/// Independent channel limits, also bounded by the manager's shared capacity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SubsystemBudget {
    pub max_pending: usize,
    pub max_in_flight: usize,
    pub max_attaches_per_frame: usize,
    pub max_detaches_per_frame: usize,
}
impl Default for SubsystemBudget {
    fn default() -> Self {
        Self {
            max_pending: 1024,
            max_in_flight: 64,
            max_attaches_per_frame: 8,
            max_detaches_per_frame: 8,
        }
    }
}

#[derive(Clone, Copy, Default)]
struct FrameUsage {
    attaches: usize,
    detaches: usize,
}
fn channel_slot(channel: SimulationChannel) -> usize {
    match channel {
        SimulationChannel::Behavior => 0,
        SimulationChannel::Navigation => 1,
        SimulationChannel::Physics => 2,
        SimulationChannel::Animation => 3,
        SimulationChannel::Rendering => 4,
        SimulationChannel::Perception => 5,
        SimulationChannel::Audio => 6,
    }
}
#[derive(Clone, Copy, Debug)]
struct Request {
    token: SubsystemToken,
    priority: i32,
    dispatched: bool,
}
/// The binding remains authoritative while an operation is pending or failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RepresentationTransition<'a> {
    Idle,
    Queued(SubsystemOperation),
    Scheduled(SubsystemOperation),
    Failed {
        operation: SubsystemOperation,
        reason: &'a str,
    },
}

pub enum SubsystemCompletion<R> {
    Attached { binding: EntityBinding, region: R },
    Detached,
    Failed,
    FailedWithReason(String),
}

/// Each channel has an independent handle namespace and ownership map.
/// A scene node may legitimately be represented by several subsystems.
pub struct SubsystemRepresentations<R> {
    epoch: SimulationEpoch,
    channels: BTreeMap<SimulationChannel, EntityRepresentationManager<R>>,
    pending: BTreeMap<SubsystemKey, Request>,
    failures: BTreeMap<SubsystemKey, RepresentationFailure>,
    next_sequence: u64,
    max_pending: usize,
    max_in_flight: usize,
    budgets: [Option<SubsystemBudget>; 7],
    frame: Option<u64>,
    usage: [FrameUsage; 7],
}
impl<R: Copy> SubsystemRepresentations<R> {
    const CHANNELS: [SimulationChannel; 7] = {
        use SimulationChannel::*;
        [
            Behavior, Navigation, Physics, Animation, Rendering, Perception, Audio,
        ]
    };

    pub fn has_pending(&self, entity: PersistentEntityId) -> bool {
        Self::CHANNELS
            .into_iter()
            .any(|channel| self.pending.contains_key(&SubsystemKey { entity, channel }))
    }

    pub fn in_flight(&self, entity: PersistentEntityId) -> bool {
        Self::CHANNELS.into_iter().any(|channel| {
            self.pending
                .get(&SubsystemKey { entity, channel })
                .is_some_and(|request| request.dispatched)
        })
    }

    pub(crate) fn release_entity(&mut self, entity: PersistentEntityId) {
        for channel in Self::CHANNELS {
            self.forget_binding(SubsystemKey { entity, channel })
                .expect("preflight excludes dispatched work");
        }
    }

    pub fn new(max_pending: usize, max_in_flight: usize) -> Self {
        Self::with_epoch(SimulationEpoch::allocate(), max_pending, max_in_flight)
    }
    pub fn with_epoch(epoch: SimulationEpoch, max_pending: usize, max_in_flight: usize) -> Self {
        Self {
            epoch,
            channels: BTreeMap::new(),
            pending: BTreeMap::new(),
            failures: BTreeMap::new(),
            next_sequence: 1,
            max_pending,
            max_in_flight,
            budgets: [None; 7],
            frame: None,
            usage: [FrameUsage::default(); 7],
        }
    }
    pub fn epoch(&self) -> SimulationEpoch {
        self.epoch
    }
    pub fn set_budget(
        &mut self,
        channel: SimulationChannel,
        budget: SubsystemBudget,
    ) -> Result<(), SubsystemError> {
        if budget.max_pending == 0 || budget.max_in_flight == 0 {
            return Err(SubsystemError::InvalidBudget);
        }
        self.budgets[channel_slot(channel)] = Some(budget);
        Ok(())
    }
    pub fn budget(&self, channel: SimulationChannel) -> Option<SubsystemBudget> {
        self.budgets[channel_slot(channel)]
    }
    pub fn budgets(&self) -> impl Iterator<Item = (SimulationChannel, SubsystemBudget)> + '_ {
        Self::CHANNELS
            .into_iter()
            .filter_map(|channel| self.budget(channel).map(|budget| (channel, budget)))
    }
    /// A duplicate or earlier frame must never refill a spent work budget.
    pub fn begin_frame(&mut self, frame: u64) -> bool {
        if self.frame.is_some_and(|previous| previous > frame) {
            return false;
        }
        if self.frame != Some(frame) {
            self.usage.fill(FrameUsage::default());
            self.frame = Some(frame);
        }
        true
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
        self.failures.remove(&key);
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
        self.failures.remove(&key);
        if let Some(generation) = self.active(key).map(|a| a.generation) {
            self.channels
                .get_mut(&key.channel)
                .expect("known channel")
                .detach(key.entity, generation)
                .map_err(SubsystemError::Binding)?;
        }
        Ok(())
    }
    pub fn transition(&self, key: SubsystemKey) -> RepresentationTransition<'_> {
        if let Some(request) = self.pending.get(&key) {
            return if request.dispatched {
                RepresentationTransition::Scheduled(request.token.operation)
            } else {
                RepresentationTransition::Queued(request.token.operation)
            };
        }
        if let Some(failure) = self.failures.get(&key) {
            return RepresentationTransition::Failed {
                operation: failure.operation,
                reason: &failure.reason,
            };
        }
        RepresentationTransition::Idle
    }
    pub fn failures(&self) -> impl Iterator<Item = &RepresentationFailure> {
        self.failures.values()
    }
    /// The host checks the applied state. Restoring a diagnostic must never
    /// enqueue an operation, allocate a resource or consume a frame budget.
    pub fn restore_failure(
        &mut self,
        failure: RepresentationFailure,
        generation: u64,
    ) -> Result<(), SubsystemError> {
        let key = SubsystemKey {
            entity: failure.entity,
            channel: failure.channel,
        };
        if generation != failure.generation {
            return Err(SubsystemError::Stale);
        }
        if self.pending.contains_key(&key) || self.failures.contains_key(&key) {
            return Err(SubsystemError::Busy);
        }
        self.failures.insert(key, failure);
        Ok(())
    }
    pub fn pending(&self, key: SubsystemKey) -> Option<SubsystemToken> {
        self.pending.get(&key).map(|r| r.token)
    }
    /// Only undispatched work can be replayed without duplicating host effects.
    pub fn queued(&self) -> impl Iterator<Item = (SubsystemToken, i32)> + '_ {
        self.pending
            .values()
            .filter(|r| !r.dispatched)
            .map(|r| (r.token, r.priority))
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
        if self.budget(key.channel).is_some_and(|budget| {
            self.pending
                .values()
                .filter(|r| r.token.key.channel == key.channel)
                .count()
                >= budget.max_pending
        }) {
            return Err(SubsystemError::Capacity);
        }
        let sequence = self.next_sequence;
        self.next_sequence = sequence.checked_add(1).ok_or(SubsystemError::Exhausted)?;
        let token = SubsystemToken {
            epoch: self.epoch,
            key,
            operation,
            owner_generation,
            sequence,
        };
        self.failures.remove(&key);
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
        let mut in_flight = [0usize; 7];
        for request in self.pending.values().filter(|r| r.dispatched) {
            in_flight[channel_slot(request.token.key.channel)] += 1;
        }
        let mut output = Vec::with_capacity(limit.min(queued.len()));
        for request in queued {
            let slot = channel_slot(request.token.key.channel);
            if let Some(budget) = self.budgets[slot] {
                let usage = self.usage[slot];
                let at_limit = match request.token.operation {
                    SubsystemOperation::Attach => usage.attaches >= budget.max_attaches_per_frame,
                    SubsystemOperation::Detach => usage.detaches >= budget.max_detaches_per_frame,
                };
                if at_limit || in_flight[slot] >= budget.max_in_flight {
                    continue;
                }
            }
            self.pending
                .get_mut(&request.token.key)
                .expect("queued request")
                .dispatched = true;
            in_flight[slot] += 1;
            match request.token.operation {
                SubsystemOperation::Attach => {
                    self.usage[slot].attaches = self.usage[slot].attaches.saturating_add(1)
                }
                SubsystemOperation::Detach => {
                    self.usage[slot].detaches = self.usage[slot].detaches.saturating_add(1)
                }
            }
            output.push(request.token);
            if output.len() == limit {
                break;
            }
        }
        output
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
        self.complete_for_owner(token, Some(current_owner_generation), result)
    }
    pub(crate) fn complete_for_owner(
        &mut self,
        token: SubsystemToken,
        generation: Option<u64>,
        result: SubsystemCompletion<R>,
    ) -> Result<(), SubsystemError> {
        let request = self.pending.get(&token.key).ok_or(SubsystemError::Stale)?;
        if request.token != token || !request.dispatched {
            return Err(SubsystemError::Stale);
        }
        self.pending.remove(&token.key);
        let current_owner_generation = generation.ok_or(SubsystemError::Stale)?;
        if token.owner_generation != current_owner_generation {
            return Err(SubsystemError::Stale);
        }
        let key = token.key;
        match (token.operation, result) {
            (
                operation,
                result @ (SubsystemCompletion::FailedWithReason(_) | SubsystemCompletion::Failed),
            ) => {
                let reason = match result {
                    SubsystemCompletion::FailedWithReason(reason) => reason,
                    _ => "adapter rejected transition".into(),
                };
                self.restore_failure(
                    RepresentationFailure {
                        entity: key.entity,
                        channel: key.channel,
                        generation: current_owner_generation,
                        operation,
                        reason,
                    },
                    current_owner_generation,
                )
            }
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
    fn failed_detach_keeps_applied_binding_and_reason_until_retry() {
        let mut m = SubsystemRepresentations::<u32>::new(2, 1);
        let k = key(1, SimulationChannel::Animation);
        m.adopt(
            k,
            EntityBinding {
                root: 9,
                entities: vec![9],
            },
            1,
        )
        .unwrap();
        let detach = SubsystemOperation::Detach;
        let token = m.request(k, detach, 2, 1).unwrap();
        assert_eq!(m.transition(k), RepresentationTransition::Queued(detach));
        assert_eq!(m.dispatch(1), [token]);
        assert_eq!(m.transition(k), RepresentationTransition::Scheduled(detach));
        m.complete(
            token,
            2,
            SubsystemCompletion::FailedWithReason("IK active".into()),
        )
        .unwrap();
        assert_eq!(
            m.transition(k),
            RepresentationTransition::Failed {
                operation: detach,
                reason: "IK active"
            }
        );
        assert_eq!(m.active(k).unwrap().binding.root, 9);
        let failure = m.failures().next().unwrap().clone();
        let mut restored = SubsystemRepresentations::<u32>::new(2, 1);
        assert_eq!(
            restored.restore_failure(failure.clone(), 3),
            Err(SubsystemError::Stale)
        );
        restored.restore_failure(failure.clone(), 2).unwrap();
        assert_eq!(
            restored.restore_failure(failure, 2),
            Err(SubsystemError::Busy)
        );
        assert_eq!(restored.transition(k), m.transition(k));
        assert!(restored.dispatch(2).is_empty());
        let retry = m.request(k, detach, 2, 1).unwrap();
        assert_eq!(m.dispatch(1), [retry]);
        assert!(m.complete(token, 2, SubsystemCompletion::Failed).is_err());
        assert_eq!(m.transition(k), RepresentationTransition::Scheduled(detach));
        m.complete(retry, 2, SubsystemCompletion::Detached).unwrap();
        assert_eq!(m.transition(k), RepresentationTransition::Idle);
        assert!(m.active(k).is_none());
    }

    #[test]
    fn queue_checkpoint_excludes_dispatched_work() {
        let mut manager = SubsystemRepresentations::<u32>::new(2, 1);
        let first = manager
            .request(
                key(1, SimulationChannel::Audio),
                SubsystemOperation::Attach,
                9,
                8,
            )
            .unwrap();
        let second = manager
            .request(
                key(2, SimulationChannel::Rendering),
                SubsystemOperation::Attach,
                4,
                3,
            )
            .unwrap();
        assert_eq!(manager.dispatch(1), [first]);
        assert_eq!(manager.queued().collect::<Vec<_>>(), [(second, 3)]);
        manager.cancel_queued(second).unwrap();
        assert_eq!(manager.queued().count(), 0);
        assert_eq!(manager.in_flight_count(), 1);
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

    #[test]
    fn completion_from_previous_session_cannot_claim_matching_new_request() {
        let key = key(1, SimulationChannel::Rendering);
        let mut previous = SubsystemRepresentations::<u32>::new(4, 1);
        let old = previous
            .request(key, SubsystemOperation::Attach, 1, 0)
            .unwrap();
        assert_eq!(previous.dispatch(1), vec![old]);

        let mut restored = SubsystemRepresentations::<u32>::new(4, 1);
        let current = restored
            .request(key, SubsystemOperation::Attach, 1, 0)
            .unwrap();
        assert_eq!(restored.dispatch(1), vec![current]);
        assert_eq!(
            restored.complete(old, 1, attached(10)),
            Err(SubsystemError::Stale)
        );
        assert!(restored.active(key).is_none());
        assert_eq!(restored.pending(key), Some(current));
        restored.complete(current, 1, attached(20)).unwrap();
        assert_eq!(
            restored.owner(SimulationChannel::Rendering, 20),
            Some(key.entity)
        );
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

    #[test]
    fn channel_queue_and_flight_limits_leave_capacity_for_other_channels() {
        let mut m = SubsystemRepresentations::<u32>::new(6, 3);
        m.set_budget(
            SimulationChannel::Audio,
            SubsystemBudget {
                max_pending: 2,
                max_in_flight: 1,
                max_attaches_per_frame: 2,
                max_detaches_per_frame: 2,
            },
        )
        .unwrap();
        let key = |id, channel| SubsystemKey {
            entity: PersistentEntityId::new(id).unwrap(),
            channel,
        };
        let first = m
            .request(
                key(1, SimulationChannel::Audio),
                SubsystemOperation::Attach,
                1,
                0,
            )
            .unwrap();
        let second = m
            .request(
                key(2, SimulationChannel::Audio),
                SubsystemOperation::Attach,
                1,
                0,
            )
            .unwrap();
        assert_eq!(
            m.request(
                key(3, SimulationChannel::Audio),
                SubsystemOperation::Attach,
                1,
                0
            ),
            Err(SubsystemError::Capacity)
        );
        let physics = m
            .request(
                key(3, SimulationChannel::Physics),
                SubsystemOperation::Attach,
                1,
                0,
            )
            .unwrap();
        let dispatched = m.dispatch(6);
        assert_eq!(dispatched.len(), 2);
        assert!(dispatched.contains(&first));
        assert!(dispatched.contains(&physics));
        assert!(m.dispatch(6).is_empty());
        m.complete(first, 1, SubsystemCompletion::Failed).unwrap();
        assert_eq!(m.dispatch(6), vec![second]);
    }

    #[test]
    fn failed_operations_consume_frame_budget_and_same_frame_cannot_reset_it() {
        let mut m = SubsystemRepresentations::<u32>::new(4, 4);
        m.set_budget(
            SimulationChannel::Audio,
            SubsystemBudget {
                max_pending: 4,
                max_in_flight: 4,
                max_attaches_per_frame: 1,
                max_detaches_per_frame: 1,
            },
        )
        .unwrap();
        assert!(m.begin_frame(10));
        for id in 1..=2 {
            m.request(
                SubsystemKey {
                    entity: PersistentEntityId::new(id).unwrap(),
                    channel: SimulationChannel::Audio,
                },
                SubsystemOperation::Attach,
                1,
                0,
            )
            .unwrap();
        }
        let work = m.dispatch(4);
        assert_eq!(work.len(), 1);
        m.complete(work[0], 1, SubsystemCompletion::Failed).unwrap();
        assert!(m.dispatch(4).is_empty());
        assert!(m.begin_frame(10));
        assert!(m.dispatch(4).is_empty());
        assert!(!m.begin_frame(9));
        assert!(m.dispatch(4).is_empty());
        assert!(m.begin_frame(11));
        assert_eq!(m.dispatch(4).len(), 1);
    }

    #[test]
    fn attach_and_detach_have_separate_channel_frame_budgets() {
        let mut m = SubsystemRepresentations::<u32>::new(8, 4);
        m.set_budget(
            SimulationChannel::Audio,
            SubsystemBudget {
                max_pending: 8,
                max_in_flight: 4,
                max_attaches_per_frame: 1,
                max_detaches_per_frame: 1,
            },
        )
        .unwrap();
        let key = |id| SubsystemKey {
            entity: PersistentEntityId::new(id).unwrap(),
            channel: SimulationChannel::Audio,
        };
        for id in 1..=2 {
            m.adopt(
                key(id),
                EntityBinding {
                    root: id,
                    entities: vec![id],
                },
                1,
            )
            .unwrap();
            m.request(key(id), SubsystemOperation::Detach, 1, -100)
                .unwrap();
        }
        for id in 3..=4 {
            m.request(key(id), SubsystemOperation::Attach, 1, 100)
                .unwrap();
        }
        assert!(m.begin_frame(1));
        let work = m.dispatch(8);
        assert_eq!(work.len(), 2);
        assert_eq!(work[0].operation, SubsystemOperation::Detach);
        assert_eq!(work[1].operation, SubsystemOperation::Attach);
        for token in work {
            m.complete(token, 1, SubsystemCompletion::Failed).unwrap();
        }
        assert!(m.dispatch(8).is_empty());
        assert!(m.begin_frame(2));
        let work = m.dispatch(8);
        assert_eq!(work.len(), 2);
        assert_eq!(work[0].key.entity.get(), 2);
        assert_eq!(work[1].key.entity.get(), 4);
    }
}
