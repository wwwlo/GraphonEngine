use crate::{PersistentEntityId as AgentId, SimulationTick};
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScheduledJob {
    pub agent: AgentId,
    pub due: SimulationTick,
    pub priority: i32,
    /// Zero is a one-shot job; positive intervals repeat from the original due tick.
    pub interval: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SelectionStats {
    pub due_jobs: usize,
    pub oldest_due_age: u64,
}

type Rank = (Reverse<i128>, SimulationTick, AgentId);

/// Caller-owned scratch keeps heap allocation across simulation ticks.
#[derive(Debug, Default)]
pub struct SelectionScratch {
    heap: BinaryHeap<Rank>,
}
impl SelectionScratch {
    pub fn capacity(&self) -> usize {
        self.heap.capacity()
    }
}

#[derive(Clone, Debug, Default)]
pub struct Scheduler {
    queue: BTreeMap<(SimulationTick, AgentId), ScheduledJob>,
    by_agent: BTreeMap<AgentId, SimulationTick>,
}

impl Scheduler {
    pub fn len(&self) -> usize {
        self.queue.len()
    }

    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    pub fn jobs(&self) -> impl Iterator<Item = &ScheduledJob> {
        self.queue.values()
    }

    pub fn schedule(&mut self, job: ScheduledJob) {
        self.cancel(job.agent);
        self.by_agent.insert(job.agent, job.due);
        self.queue.insert((job.due, job.agent), job);
    }

    /// Change cadence without dropping a pending occurrence or resetting queue debt.
    pub fn set_interval(&mut self, agent: AgentId, interval: u64) -> bool {
        let Some(due) = self.by_agent.get(&agent).copied() else {
            return false;
        };
        let Some(job) = self.queue.get_mut(&(due, agent)) else {
            return false;
        };
        job.interval = interval;
        true
    }
    pub fn cancel(&mut self, agent: AgentId) {
        if let Some(due) = self.by_agent.remove(&agent) {
            self.queue.remove(&(due, agent));
        }
    }

    pub fn due_count(&self, tick: SimulationTick) -> usize {
        self.queue
            .values()
            .take_while(|job| job.due <= tick)
            .count()
    }

    /// Stable priority + ageing, then earliest due tick and persistent ID.
    /// No dependence on hash iteration, elapsed CPU time or worker completion.
    ///
    /// Selection keeps only the best `budget` ranks in a max-heap. A large
    /// overdue backlog therefore costs O(due * log(budget)) instead of sorting
    /// every due job. The final sort is bounded by the configured work budget.
    pub fn select_into(&self, tick: SimulationTick, budget: usize, output: &mut Vec<ScheduledJob>) {
        let _ = self.select_into_with_stats(tick, budget, output, &mut SelectionScratch::default());
    }

    pub fn select_into_with_stats(
        &self,
        tick: SimulationTick,
        budget: usize,
        output: &mut Vec<ScheduledJob>,
        scratch: &mut SelectionScratch,
    ) -> SelectionStats {
        output.clear();
        let selected = &mut scratch.heap;
        selected.clear();
        selected.reserve(budget.min(self.queue.len()));
        let mut due_jobs = 0usize;
        let mut oldest_due_age = 0u64;

        for job in self.queue.values().take_while(|job| job.due <= tick) {
            let age = tick.get() - job.due.get();
            if due_jobs == 0 {
                oldest_due_age = age;
            }
            due_jobs += 1;
            if budget == 0 {
                continue;
            }

            let effective_priority = i128::from(job.priority) + i128::from(age);
            let rank = (Reverse(effective_priority), job.due, job.agent);
            if selected.len() < budget {
                selected.push(rank);
            } else if selected.peek().is_some_and(|worst| rank < *worst) {
                selected.pop();
                selected.push(rank);
            }
        }

        output.reserve(selected.len());
        while let Some((_, due, agent)) = selected.pop() {
            if let Some(job) = self.queue.get(&(due, agent)) {
                output.push(*job);
            }
        }

        output.reverse();
        SelectionStats {
            due_jobs,
            oldest_due_age,
        }
    }

    /// A delayed recurring job retains its original cadence. Each selected job
    /// advances exactly one cursor; no missed logical occurrences are dropped.
    pub fn complete(&mut self, job: ScheduledJob) {
        self.cancel(job.agent);
        if job.interval != 0 {
            if let Some(next) = job.due.get().checked_add(job.interval) {
                self.schedule(ScheduledJob {
                    due: SimulationTick::new(next),
                    ..job
                });
            }
        }
    }
}

/// Version 1 counter-based stream. Purpose/sequence are stable domain keys;
/// actual worker count and execution order do not participate in the seed.
pub fn deterministic_random(
    seed: u64,
    agent: AgentId,
    tick: SimulationTick,
    purpose: u64,
    sequence: u64,
) -> u64 {
    fn mix(mut x: u64) -> u64 {
        x = (x ^ (x >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94d049bb133111eb);
        x ^ (x >> 31)
    }
    let mut value = mix(seed ^ 0x9e3779b97f4a7c15);
    for key in [agent.get(), tick.get(), purpose, sequence] {
        value = mix(value ^ mix(key.wrapping_add(0x9e3779b97f4a7c15)));
    }
    value
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_heap_matches_reference_and_reuses_storage() {
        let mut scheduler = Scheduler::default();
        for n in 1..=100_000u64 {
            scheduler.schedule(ScheduledJob {
                agent: AgentId::new(n).unwrap(),
                due: SimulationTick::new(n % 31),
                priority: (n % 23) as i32 - 11,
                interval: 7,
            });
        }
        let tick = SimulationTick::new(30);
        let mut expected = scheduler.jobs().copied().collect::<Vec<_>>();
        expected.sort_unstable_by_key(|j| {
            (
                Reverse(i128::from(j.priority) + i128::from(tick.get() - j.due.get())),
                j.due,
                j.agent,
            )
        });
        let mut scratch = SelectionScratch::default();
        let mut out = Vec::new();
        let stats = scheduler.select_into_with_stats(tick, 4096, &mut out, &mut scratch);
        assert_eq!(stats.due_jobs, 100_000);
        assert_eq!(stats.oldest_due_age, 30);
        assert_eq!(out, expected[..4096]);
        let cap = scratch.capacity();
        scheduler.select_into_with_stats(tick, 128, &mut out, &mut scratch);
        assert_eq!(out, expected[..128]);
        assert_eq!(scratch.capacity(), cap);
        scheduler.select_into_with_stats(tick, 0, &mut out, &mut scratch);
        assert!(out.is_empty());
    }
}
