//! Bounded simulation trace independent of domain records.
use crate::{PersistentEntityId as AgentId, SimulationTick};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum DebugStage {
    Scheduler,
    Navigation,
    Cognition,
    Combat,
    Economy,
    Population,
    Events,
    LOD,
    Materialization,
    Save,
    Restore,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TraceRecord {
    pub tick: SimulationTick,
    pub agent: Option<AgentId>,
    pub stage: DebugStage,
    pub code: String,
    pub elapsed_micros: u64,
    pub details: String,
}
#[derive(Clone, Debug, PartialEq)]
pub struct TimingQuantiles {
    pub p50_micros: u64,
    pub p95_micros: u64,
    pub p99_micros: u64,
    pub count: usize,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DebuggerCheckpoint {
    pub selected: Option<AgentId>,
    pub enabled: bool,
    #[serde(default)]
    pub paused_by_debugger: bool,
    #[serde(default)]
    pub filter: Option<DebugStage>,
}
pub struct SimulationTrace {
    state: DebuggerCheckpoint,
    trace: VecDeque<TraceRecord>,
    capacity: usize,
    samples: BTreeMap<DebugStage, VecDeque<u64>>,
    sample_limit: usize,
    dropped: u64,
}
impl Default for SimulationTrace {
    fn default() -> Self {
        Self::new(2048, 512)
    }
}
impl SimulationTrace {
    pub fn new(capacity: usize, sample_limit: usize) -> Self {
        Self {
            state: DebuggerCheckpoint::default(),
            trace: VecDeque::new(),
            capacity,
            samples: BTreeMap::new(),
            sample_limit,
            dropped: 0,
        }
    }
    pub fn enable(&mut self, enabled: bool) {
        self.state.enabled = enabled;
    }
    pub fn enabled(&self) -> bool {
        self.state.enabled
    }
    pub fn paused_by_debugger(&self) -> bool {
        self.state.paused_by_debugger
    }
    pub fn set_paused_by_debugger(&mut self, paused: bool) {
        self.state.paused_by_debugger = paused;
    }
    pub fn select(&mut self, agent: Option<AgentId>) {
        self.state.selected = agent;
    }
    pub fn set_filter(&mut self, stage: Option<DebugStage>) {
        self.state.filter = stage;
    }
    pub fn selected(&self) -> Option<AgentId> {
        self.state.selected
    }
    pub fn dropped(&self) -> u64 {
        self.dropped
    }
    pub fn checkpoint(&self) -> DebuggerCheckpoint {
        self.state.clone()
    }
    pub fn restore(&mut self, state: DebuggerCheckpoint) {
        self.state = state;
        self.trace.clear();
        self.samples.clear();
        self.dropped = 0;
    }
    pub fn record(&mut self, record: TraceRecord) {
        if !self.state.enabled {
            return;
        }
        if self.sample_limit > 0 {
            let samples = self.samples.entry(record.stage).or_default();
            samples.push_back(record.elapsed_micros);
            while samples.len() > self.sample_limit {
                samples.pop_front();
            }
        }
        if self.capacity == 0 {
            self.dropped += 1;
            return;
        }
        self.trace.push_back(record);
        while self.trace.len() > self.capacity {
            self.trace.pop_front();
            self.dropped += 1;
        }
    }
    pub fn trace(&self) -> impl DoubleEndedIterator<Item = &TraceRecord> {
        self.trace
            .iter()
            .filter(|r| self.state.filter.is_none_or(|stage| stage == r.stage))
    }
    pub fn quantiles(&self, stage: DebugStage) -> Option<TimingQuantiles> {
        let mut values: Vec<_> = self.samples.get(&stage)?.iter().copied().collect();
        if values.is_empty() {
            return None;
        }
        values.sort_unstable();
        let percentile = |p: usize| values[((values.len() - 1) * p + 99) / 100];
        Some(TimingQuantiles {
            p50_micros: percentile(50),
            p95_micros: percentile(95),
            p99_micros: percentile(99),
            count: values.len(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_trace_works_for_generic_entity_and_checkpoint() {
        let id = AgentId::new(700).unwrap();
        let mut d = SimulationTrace::new(2, 2);
        d.enable(true);
        d.select(Some(id));
        for n in 1..=4 {
            d.record(TraceRecord {
                tick: SimulationTick::new(n),
                agent: Some(id),
                stage: DebugStage::LOD,
                code: "representation".into(),
                elapsed_micros: n,
                details: String::new(),
            });
        }
        assert_eq!(d.dropped(), 2);
        assert_eq!(d.trace().count(), 2);
        assert_eq!(d.quantiles(DebugStage::LOD).unwrap().p99_micros, 4);
        let saved = serde_yaml_ng::to_string(&d.checkpoint()).unwrap();
        d.restore(serde_yaml_ng::from_str(&saved).unwrap());
        assert_eq!(d.selected(), Some(id));
        assert!(d.enabled());
        assert_eq!(d.trace().count(), 0);
        assert_eq!(d.dropped(), 0);
    }
}
