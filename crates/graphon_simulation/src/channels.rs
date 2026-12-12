use crate::{lod_index, LodReason, PersistentEntityId, SimulationLod as Lod, SimulationLodConfig};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Independent policy domains. Representation residency remains a separate decision.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SimulationChannel {
    Behavior,
    Navigation,
    Physics,
    Animation,
    Rendering,
    Perception,
    Audio,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ChannelPreference {
    pub priority: i32,
    pub override_lod: Option<Lod>,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ChannelLodPolicy {
    pub distances: SimulationLodConfig,
    /// Extra high-detail slots unlocked by logical queue debt.
    pub burst: usize,
    pub full_burst_at: u64,
    pub require_resident: bool,
    pub prefer_visible: bool,
    pub prefer_audible: bool,
}
impl Default for ChannelLodPolicy {
    fn default() -> Self {
        Self {
            distances: SimulationLodConfig::default(),
            burst: 0,
            full_burst_at: 32,
            require_resident: false,
            prefer_visible: false,
            prefer_audible: false,
        }
    }
}
impl ChannelLodPolicy {
    pub fn valid(self) -> bool {
        self.distances.valid()
            && self.full_burst_at > 0
            && self.distances.max_online.saturating_add(self.burst) <= 1_000_000
            && self.distances.max_changes <= 1_000_000
            && (self.distances.strategic + self.distances.hysteresis).is_finite()
    }
    pub fn high_budget(self, debt_ticks: u64) -> usize {
        let age = debt_ticks.min(self.full_burst_at);
        self.distances.max_online.saturating_add(
            (u128::from(age) * self.burst as u128 / u128::from(self.full_burst_at.max(1))) as usize,
        )
    }
}
pub type ChannelLodConfig = BTreeMap<SimulationChannel, ChannelLodPolicy>;

#[derive(Clone, Copy, Debug)]
pub struct ChannelInput {
    pub entity: PersistentEntityId,
    pub distance: f32,
    pub resident: bool,
    pub critical: bool,
    pub visible: bool,
    pub audible: bool,
    pub preference: ChannelPreference,
}
#[derive(Clone, Copy, Debug)]
pub struct ChannelDecision {
    pub entity: PersistentEntityId,
    pub previous: Lod,
    pub desired: Lod,
    pub reason: LodReason,
    pub allowed: bool,
}
#[derive(Clone, Debug)]
pub struct ChannelPlan {
    pub channel: SimulationChannel,
    pub tick: u64,
    pub high_budget: usize,
    pub decisions: Vec<ChannelDecision>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ChannelState {
    levels: BTreeMap<PersistentEntityId, (Lod, u64)>,
    applied_tick: Option<u64>,
    applied_count: usize,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChannelLodCheckpoint {
    pub config: ChannelLodConfig,
    states: BTreeMap<SimulationChannel, ChannelState>,
}
#[derive(Default)]
pub struct ChannelLodManager {
    data: ChannelLodCheckpoint,
}
impl ChannelLodManager {
    pub fn new(config: ChannelLodConfig) -> Option<Self> {
        if config.values().any(|p| !p.valid()) {
            return None;
        }
        let states = config
            .keys()
            .map(|&c| (c, ChannelState::default()))
            .collect();
        Some(Self {
            data: ChannelLodCheckpoint { config, states },
        })
    }
    pub fn checkpoint(&self) -> ChannelLodCheckpoint {
        self.data.clone()
    }
    pub fn restore(
        data: ChannelLodCheckpoint,
        tick: u64,
        exists: impl Fn(PersistentEntityId) -> bool,
    ) -> Option<Self> {
        Self::restore_for_channels(data, tick, |_, id| exists(id))
    }
    pub fn restore_for_channels(
        data: ChannelLodCheckpoint,
        tick: u64,
        exists: impl Fn(SimulationChannel, PersistentEntityId) -> bool,
    ) -> Option<Self> {
        if data.config.values().any(|p| !p.valid()) || data.states.len() != data.config.len() {
            return None;
        }
        for (&channel, state) in &data.states {
            let p = data.config.get(&channel)?;
            if state.applied_tick.is_some_and(|t| t > tick)
                || state.applied_count > p.distances.max_changes
                || state.applied_tick.is_none() && state.applied_count != 0
                || state
                    .levels
                    .iter()
                    .any(|(&id, &(_, changed))| changed > tick || !exists(channel, id))
            {
                return None;
            }
        }
        Some(Self { data })
    }
    /// Actual confirmed levels; untracked live entities are Strategic.
    pub fn counts(
        &self,
        channel: SimulationChannel,
        entities: impl IntoIterator<Item = PersistentEntityId>,
    ) -> Option<[usize; 4]> {
        let state = self.data.states.get(&channel)?;
        let mut counts = [0; 4];
        for id in entities {
            let lod = state.levels.get(&id).map_or(Lod::Strategic, |v| v.0);
            counts[lod_index(lod)] += 1;
        }
        Some(counts)
    }
    pub fn config(&self) -> &ChannelLodConfig {
        &self.data.config
    }
    pub fn current(&self, channel: SimulationChannel, id: PersistentEntityId) -> Option<Lod> {
        Some(
            self.data
                .states
                .get(&channel)?
                .levels
                .get(&id)
                .map_or(Lod::Strategic, |s| s.0),
        )
    }
    /// Explicitly observed or confirmed state; unlike current(), absence
    /// does not imply a host resource has been detached.
    pub fn observed(&self, channel: SimulationChannel, id: PersistentEntityId) -> Option<Lod> {
        self.data.states.get(&channel)?.levels.get(&id).map(|s| s.0)
    }
    /// Reconcile an independently observed host state without spending a
    /// transition budget. This is not a request or a planned transition.
    /// Existing over-budget resources remain counted until actually retired.
    pub fn observe(
        &mut self,
        channel: SimulationChannel,
        id: PersistentEntityId,
        lod: Lod,
        tick: u64,
    ) -> bool {
        let Some(state) = self.data.states.get_mut(&channel) else {
            return false;
        };
        if state.applied_tick.is_some_and(|t| t > tick)
            || state.levels.get(&id).is_some_and(|s| s.1 > tick)
        {
            return false;
        }
        if state.levels.get(&id).is_none_or(|s| s.0 != lod) {
            state.levels.insert(id, (lod, tick));
        }
        true
    }
    pub fn tracked(&self) -> impl Iterator<Item = PersistentEntityId> + '_ {
        self.data.states.values().flat_map(|s| {
            s.levels
                .iter()
                .filter(|(_, l)| l.0 != Lod::Strategic)
                .map(|(&id, _)| id)
        })
    }
    pub fn max_distance(&self) -> f32 {
        self.data
            .config
            .values()
            .map(|p| p.distances.strategic + p.distances.hysteresis)
            .fold(0., f32::max)
    }
    pub fn forget_channel(&mut self, channel: SimulationChannel, id: PersistentEntityId) {
        if let Some(state) = self.data.states.get_mut(&channel) {
            state.levels.remove(&id);
        }
    }
    pub fn forget(&mut self, id: PersistentEntityId) {
        for s in self.data.states.values_mut() {
            s.levels.remove(&id);
        }
    }
}
impl ChannelLodManager {
    pub fn plan(
        &self,
        channel: SimulationChannel,
        tick: u64,
        debt_ticks: u64,
        inputs: &[ChannelInput],
    ) -> Option<ChannelPlan> {
        let p = *self.data.config.get(&channel)?;
        let state = self.data.states.get(&channel)?;
        if state.applied_tick.is_some_and(|t| t > tick) {
            return None;
        }
        let budget = p.high_budget(debt_ticks);
        let mut candidates: Vec<_> = inputs
            .iter()
            .copied()
            .filter(|i| i.distance.is_finite() && i.distance >= 0.)
            .collect();
        candidates.sort_unstable_by(|a, b| {
            b.critical
                .cmp(&a.critical)
                .then_with(|| b.preference.priority.cmp(&a.preference.priority))
                .then_with(|| {
                    b.preference
                        .override_lod
                        .is_some()
                        .cmp(&a.preference.override_lod.is_some())
                })
                .then_with(|| (p.prefer_visible && b.visible).cmp(&(p.prefer_visible && a.visible)))
                .then_with(|| (p.prefer_audible && b.audible).cmp(&(p.prefer_audible && a.audible)))
                .then_with(|| a.distance.total_cmp(&b.distance))
                .then_with(|| a.entity.cmp(&b.entity))
                .then_with(|| b.resident.cmp(&a.resident))
                .then_with(|| a.preference.override_lod.cmp(&b.preference.override_lod))
        });
        let present: BTreeSet<_> = candidates.iter().map(|i| i.entity).collect();
        let mut slots = budget.saturating_sub(
            state
                .levels
                .iter()
                .filter(|(id, l)| l.0.online() && !present.contains(id))
                .count(),
        );
        let mut seen = BTreeSet::new();
        let mut decisions = Vec::with_capacity(candidates.len());
        for i in candidates {
            if !seen.insert(i.entity) {
                continue;
            }
            let prev = state.levels.get(&i.entity).map_or(Lod::Strategic, |s| s.0);
            let d = p.distances;
            let classify = |h: f32| {
                if i.distance <= d.full + if prev == Lod::Full { h } else { 0. } {
                    Lod::Full
                } else if i.distance <= d.reduced + if prev <= Lod::Reduced { h } else { 0. } {
                    Lod::Reduced
                } else if i.distance <= d.strategic + if prev <= Lod::Abstract { h } else { 0. } {
                    Lod::Abstract
                } else {
                    Lod::Strategic
                }
            };
            let mut desired = classify(d.hysteresis);
            let mut reason = if desired != classify(0.) {
                LodReason::Hysteresis
            } else {
                LodReason::Distance
            };
            if i.critical {
                desired = Lod::Full;
                reason = LodReason::Critical;
            } else if let Some(lod) = i.preference.override_lod {
                desired = lod;
                reason = LodReason::Override;
            } else if p.prefer_visible && i.visible {
                desired = Lod::Full;
                reason = LodReason::Visible;
            } else if p.prefer_audible && i.audible {
                desired = Lod::Full;
                reason = LodReason::Audible;
            }
            if p.require_resident && !i.resident && desired.online() {
                desired = Lod::Abstract;
                reason = LodReason::NotResident;
            }
            if desired.online() {
                if slots > 0 {
                    slots -= 1;
                } else {
                    desired = Lod::Abstract;
                    reason = LodReason::Budget;
                }
            }
            let mut allowed = desired != prev;
            if allowed
                && !matches!(
                    reason,
                    LodReason::Critical
                        | LodReason::NotResident
                        | LodReason::Budget
                        | LodReason::Override
                )
                && state
                    .levels
                    .get(&i.entity)
                    .is_some_and(|s| tick.saturating_sub(s.1) < d.dwell_ticks)
            {
                allowed = false;
                reason = LodReason::Dwell;
            }
            decisions.push(ChannelDecision {
                entity: i.entity,
                previous: prev,
                desired,
                reason,
                allowed,
            });
        }
        // Free capacity before attempting promotions. Stable partition preserves rank.
        decisions.sort_by_key(|d| !(d.previous.online() && !d.desired.online()));
        let mut changes = if state.applied_tick == Some(tick) {
            state.applied_count
        } else {
            0
        };
        let mut high = state.levels.values().filter(|s| s.0.online()).count();
        for d in &mut decisions {
            if !d.allowed {
                continue;
            }
            if changes >= p.distances.max_changes {
                d.allowed = false;
                d.reason = LodReason::ChangeBudget;
                continue;
            }
            if d.desired.online() && !d.previous.online() {
                if high >= budget {
                    d.allowed = false;
                    d.reason = LodReason::Budget;
                    continue;
                }
                high += 1;
            } else if d.previous.online() && !d.desired.online() {
                high -= 1;
            }
            changes += 1;
        }
        Some(ChannelPlan {
            channel,
            tick,
            high_budget: budget,
            decisions,
        })
    }
    /// Confirm only after a channel adapter has applied the decision. Rechecks
    /// the actual capacity, so a failed demotion cannot over-admit promotions.
    pub fn confirm(&mut self, plan: &ChannelPlan, decision: ChannelDecision) -> bool {
        self.apply_with(plan, decision, || true)
    }
    /// Reserve admission before touching a synchronous host adapter. A failed
    /// adapter changes neither the confirmed state nor the transition budget.
    pub fn apply_with(
        &mut self,
        plan: &ChannelPlan,
        decision: ChannelDecision,
        apply: impl FnOnce() -> bool,
    ) -> bool {
        let Some(p) = self.data.config.get(&plan.channel) else {
            return false;
        };
        let Some(state) = self.data.states.get_mut(&plan.channel) else {
            return false;
        };
        let current = state.levels.get(&decision.entity).copied();
        if !decision.allowed
            || decision.previous == decision.desired
            || current.map_or(Lod::Strategic, |s| s.0) != decision.previous
            || current.is_some_and(|s| s.1 >= plan.tick)
            || state.applied_tick.is_some_and(|t| t > plan.tick)
        {
            return false;
        }
        let applied = if state.applied_tick == Some(plan.tick) {
            state.applied_count
        } else {
            0
        };
        if applied >= p.distances.max_changes {
            return false;
        }
        if decision.desired.online()
            && !decision.previous.online()
            && state.levels.values().filter(|s| s.0.online()).count()
                >= plan.high_budget.min(p.high_budget(u64::MAX))
        {
            return false;
        }
        if !apply() {
            return false;
        }
        state.applied_tick = Some(plan.tick);
        state.applied_count = applied + 1;
        state
            .levels
            .insert(decision.entity, (decision.desired, plan.tick));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn input(id: u64, distance: f32, priority: i32) -> ChannelInput {
        ChannelInput {
            entity: PersistentEntityId::new(id).unwrap(),
            distance,
            resident: false,
            critical: false,
            visible: false,
            audible: false,
            preference: ChannelPreference {
                priority,
                override_lod: None,
            },
        }
    }
    fn policy(max: usize, changes: usize) -> ChannelLodPolicy {
        let mut p = ChannelLodPolicy::default();
        p.distances.max_online = max;
        p.distances.max_changes = changes;
        p
    }
    fn apply(m: &mut ChannelLodManager, p: &ChannelPlan) {
        for &d in &p.decisions {
            if d.allowed {
                assert!(m.confirm(p, d));
            }
        }
    }
    #[test]
    fn observed_host_state_and_failed_adapter_do_not_fake_admission() {
        use SimulationChannel::Rendering;
        let mut p = policy(1, 2);
        p.distances.dwell_ticks = 0;
        let mut m = ChannelLodManager::new(BTreeMap::from([(Rendering, p)])).unwrap();
        let a = input(1, 1000., 0);
        let b = input(2, 1., 0);
        assert_eq!(m.observed(Rendering, a.entity), None);
        assert!(m.observe(Rendering, a.entity, Lod::Full, 1));
        assert_eq!(m.observed(Rendering, a.entity), Some(Lod::Full));
        let plan = m.plan(Rendering, 2, 0, &[a, b]).unwrap();
        let retire = *plan
            .decisions
            .iter()
            .find(|d| d.entity == a.entity)
            .unwrap();
        let promote = *plan
            .decisions
            .iter()
            .find(|d| d.entity == b.entity)
            .unwrap();
        assert!(retire.allowed && promote.allowed);
        assert!(!m.apply_with(&plan, retire, || false));
        assert!(!m.apply_with(&plan, promote, || panic!("over-budget host call")));
        assert_eq!(m.observed(Rendering, a.entity), Some(Lod::Full));
        assert!(m.apply_with(&plan, retire, || true));
        assert!(m.apply_with(&plan, promote, || true));
        assert_eq!(m.observed(Rendering, a.entity), Some(Lod::Strategic));
        assert_eq!(m.observed(Rendering, b.entity), Some(Lod::Full));
        assert!(!m.observe(Rendering, a.entity, Lod::Full, 1));
        assert!(!m.apply_with(&plan, promote, || panic!("stale host call")));
    }
    #[test]
    fn channels_are_independent_and_residency_is_local() {
        use SimulationChannel::*;
        let logical = policy(4, 4);
        let physical = ChannelLodPolicy {
            require_resident: true,
            ..logical
        };
        let mut m =
            ChannelLodManager::new(BTreeMap::from([(Behavior, logical), (Physics, physical)]))
                .unwrap();
        let i = input(1, 10., 0);
        let a = m.plan(Behavior, 1, 0, &[i]).unwrap();
        let b = m.plan(Physics, 1, 0, &[i]).unwrap();
        assert_eq!(a.decisions[0].desired, Lod::Full);
        assert_eq!(b.decisions[0].desired, Lod::Abstract);
        apply(&mut m, &a);
        apply(&mut m, &b);
        assert_eq!(m.current(Behavior, i.entity), Some(Lod::Full));
        assert_eq!(m.current(Physics, i.entity), Some(Lod::Abstract));
        assert_eq!(m.current(Navigation, i.entity), None);
    }
    #[test]
    fn adaptive_budget_preempts_lower_priority_and_rechecks_capacity() {
        use SimulationChannel::Behavior;
        let p = ChannelLodPolicy {
            burst: 2,
            full_burst_at: 10,
            ..policy(1, 8)
        };
        let mut m = ChannelLodManager::new(BTreeMap::from([(Behavior, p)])).unwrap();
        let a = input(1, 10., 0);
        let b = input(2, 20., 10);
        let c = input(3, 30., 1);
        let plan = m.plan(Behavior, 1, 10, &[a, b, c]).unwrap();
        assert_eq!(plan.high_budget, 3);
        apply(&mut m, &plan);
        let plan = m.plan(Behavior, 2, 0, &[a, b, c]).unwrap();
        assert_eq!(plan.high_budget, 1);
        assert!(plan
            .decisions
            .iter()
            .take(2)
            .all(|d| d.previous.online() && !d.desired.online()));
        apply(&mut m, &plan);
        assert_eq!(m.current(Behavior, b.entity), Some(Lod::Full));
        assert_eq!(m.current(Behavior, a.entity), Some(Lod::Abstract));
        let high = input(4, 1., 20);
        let plan = m.plan(Behavior, 3, 0, &[a, b, c, high]).unwrap();
        let promote = *plan
            .decisions
            .iter()
            .find(|d| d.entity == high.entity)
            .unwrap();
        assert!(promote.allowed);
        assert!(!m.confirm(&plan, promote)); // previous high slot not yet released
        apply(&mut m, &plan);
        assert_eq!(m.current(Behavior, high.entity), Some(Lod::Full));
    }
    #[test]
    fn transition_limit_is_per_tick_and_checkpoint_preserves_it() {
        use SimulationChannel::Navigation;
        let mut m = ChannelLodManager::new(BTreeMap::from([(Navigation, policy(4, 1))])).unwrap();
        let a = input(1, 10., 0);
        let b = input(2, 20., 0);
        let plan = m.plan(Navigation, 1, 0, &[a, b]).unwrap();
        assert_eq!(plan.decisions.iter().filter(|d| d.allowed).count(), 1);
        apply(&mut m, &plan);
        let yaml = serde_yaml_ng::to_string(&m.checkpoint()).unwrap();
        let mut m =
            ChannelLodManager::restore(serde_yaml_ng::from_str(&yaml).unwrap(), 1, |_| true)
                .unwrap();
        assert!(m
            .plan(Navigation, 1, 0, &[a, b])
            .unwrap()
            .decisions
            .iter()
            .all(|d| !d.allowed));
        let plan = m.plan(Navigation, 2, 0, &[a, b]).unwrap();
        apply(&mut m, &plan);
        assert_eq!(m.current(Navigation, b.entity), Some(Lod::Full));
        assert!(ChannelLodManager::restore(m.checkpoint(), 0, |_| true).is_none());
        assert!(ChannelLodManager::restore(m.checkpoint(), 2, |_| false).is_none());
    }
    #[test]
    fn hysteresis_and_dwell_cover_all_levels() {
        use SimulationChannel::Animation;
        let mut m = ChannelLodManager::new(BTreeMap::from([(Animation, policy(4, 4))])).unwrap();
        let a = input(1, 49., 0);
        let plan = m.plan(Animation, 1, 0, &[a]).unwrap();
        apply(&mut m, &plan);
        let plan = m.plan(Animation, 8, 0, &[input(1, 55., 0)]).unwrap();
        assert_eq!(plan.decisions[0].reason, LodReason::Hysteresis);
        assert_eq!(plan.decisions[0].desired, Lod::Full);
        let plan = m.plan(Animation, 2, 0, &[input(1, 200., 0)]).unwrap();
        assert_eq!(plan.decisions[0].reason, LodReason::Dwell);
        let plan = m.plan(Animation, 8, 0, &[input(1, 200., 0)]).unwrap();
        apply(&mut m, &plan);
        let plan = m.plan(Animation, 15, 0, &[input(1, 505., 0)]).unwrap();
        assert_eq!(plan.decisions[0].desired, Lod::Abstract);
        let plan = m.plan(Animation, 15, 0, &[input(1, 511., 0)]).unwrap();
        apply(&mut m, &plan);
        assert_eq!(m.current(Animation, a.entity), Some(Lod::Strategic));
    }
}

#[cfg(test)]
mod diagnostics_tests {
    use super::*;
    #[test]
    fn counts_include_untracked_and_distinguish_unconfigured() {
        let a = PersistentEntityId::new(1).unwrap();
        let b = PersistentEntityId::new(2).unwrap();
        let mut manager = ChannelLodManager::new(
            [(SimulationChannel::Physics, ChannelLodPolicy::default())]
                .into_iter()
                .collect(),
        )
        .unwrap();
        let input = ChannelInput {
            entity: a,
            distance: 0.,
            resident: true,
            critical: true,
            visible: true,
            audible: false,
            preference: Default::default(),
        };
        let plan = manager
            .plan(SimulationChannel::Physics, 1, 0, &[input])
            .unwrap();
        let decision = plan.decisions[0];
        assert_eq!(
            manager.counts(SimulationChannel::Physics, [a, b]),
            Some([0, 0, 0, 2])
        );
        assert!(manager.confirm(&plan, decision));
        assert_eq!(
            manager.counts(SimulationChannel::Physics, [a, b]),
            Some([1, 0, 0, 1])
        );
        assert_eq!(manager.counts(SimulationChannel::Rendering, [a, b]), None);
    }
}
