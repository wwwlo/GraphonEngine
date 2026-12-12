//! Performance configuration and observable evidence. Backlog-based adaptive
//! budgets use *simulation time only*: no CPU elapsed time enters decisions.
use crate::{RuntimeMetrics, SimulationTick};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AdaptiveBudget {
    /// Minimum ordinary worker jobs per logical tick.
    pub base: usize,
    /// Maximum additional jobs due to accrued queue debt.
    pub burst: usize,
    /// Age (ticks) at which the additional budget is fully unlocked.
    pub full_burst_at: u64,
    /// Reservations for critical event processing (not used by AI jobs).
    pub critical_event_reserve: usize,
}
impl Default for AdaptiveBudget {
    fn default() -> Self {
        Self {
            base: 4096,
            burst: 0,
            full_burst_at: 32,
            critical_event_reserve: 128,
        }
    }
}
impl AdaptiveBudget {
    pub fn valid(&self) -> bool {
        self.base > 0
            && self.base <= 1_000_000
            && self.burst <= 1_000_000
            && self.base.saturating_add(self.burst) <= 1_000_000
            && self.full_burst_at > 0
    }
    pub fn budget(&self, metrics: &RuntimeMetrics) -> usize {
        if self.burst == 0 {
            return self.base;
        }
        let debt = metrics.oldest_due_age.min(self.full_burst_at);
        let bonus = (debt as u128 * self.burst as u128 / self.full_burst_at as u128) as usize;
        self.base.saturating_add(bonus).min(1_000_000)
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Percentiles {
    pub p50: u64,
    pub p95: u64,
    pub p99: u64,
    pub count: usize,
}
#[derive(Clone, Debug)]
pub struct BudgetHistory {
    cap: usize,
    samples: VecDeque<u64>,
    pub max_deferred: usize,
    pub max_due_age: u64,
}
impl BudgetHistory {
    pub fn new(cap: usize) -> Self {
        Self {
            cap,
            samples: VecDeque::with_capacity(cap.min(4096)),
            max_deferred: 0,
            max_due_age: 0,
        }
    }
    pub fn observe(&mut self, metrics: &RuntimeMetrics) {
        let cost = metrics
            .selection_nanos
            .saturating_add(metrics.snapshot_nanos)
            .saturating_add(metrics.evaluate_nanos)
            .saturating_add(metrics.commit_nanos);
        self.max_deferred = self.max_deferred.max(metrics.deferred_jobs);
        self.max_due_age = self.max_due_age.max(metrics.oldest_due_age);
        if self.cap == 0 {
            return;
        }
        if self.samples.len() == self.cap {
            self.samples.pop_front();
        }
        self.samples
            .push_back((cost / 1000).min(u64::MAX as u128) as u64);
    }
    pub fn percentiles(&self) -> Option<Percentiles> {
        if self.samples.is_empty() {
            return None;
        }
        let mut v = self.samples.iter().copied().collect::<Vec<_>>();
        v.sort_unstable();
        let p = |pct: usize| v[(v.len() - 1) * pct / 100];
        Some(Percentiles {
            p50: p(50),
            p95: p(95),
            p99: p(99),
            count: v.len(),
        })
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PerformanceGate {
    pub reference_agents: usize,
    pub max_p95_microseconds: u64,
    pub max_queue_age: u64,
}
impl Default for PerformanceGate {
    fn default() -> Self {
        Self {
            reference_agents: 1000,
            max_p95_microseconds: 2000,
            max_queue_age: 32,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GateStatus {
    NotMeasured,
    Pass { p95_us: u64, age: u64 },
    Fail { p95_us: u64, age: u64 },
}
impl PerformanceGate {
    pub fn assess(&self, history: &BudgetHistory, observed_agents: usize) -> GateStatus {
        if observed_agents != self.reference_agents {
            return GateStatus::NotMeasured;
        }
        let Some(p) = history.percentiles() else {
            return GateStatus::NotMeasured;
        };
        if p.count < 100 {
            return GateStatus::NotMeasured;
        }
        if p.p95 <= self.max_p95_microseconds && history.max_due_age <= self.max_queue_age {
            GateStatus::Pass {
                p95_us: p.p95,
                age: history.max_due_age,
            }
        } else {
            GateStatus::Fail {
                p95_us: p.p95,
                age: history.max_due_age,
            }
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PerfRunDescription {
    pub seed: u64,
    pub agent_count: usize,
    pub duration_ticks: u64,
    pub start: SimulationTick,
    pub threads: usize,
    pub build: String,
    pub host: String,
}
