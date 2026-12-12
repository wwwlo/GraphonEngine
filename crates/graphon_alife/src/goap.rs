//! Bounded GOAP search over typed, explicit facts. No World access in planners.
use crate::{AgentId, AssetUid, RegionId};
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum FactValue {
    Bool(bool),
    Integer(i64),
    Agent(AgentId),
    Region(RegionId),
    Asset(AssetUid),
}
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WorldFacts(pub BTreeMap<AssetUid, FactValue>);
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Condition {
    pub key: AssetUid,
    pub value: FactValue,
}
impl Condition {
    pub fn matches(&self, state: &WorldFacts) -> bool {
        state.0.get(&self.key) == Some(&self.value)
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionSpec {
    pub id: AssetUid,
    pub preconditions: Vec<Condition>,
    pub effects: Vec<Condition>,
    pub cost: u32,
    #[serde(default)]
    pub online_only: bool,
    #[serde(default)]
    pub needs_claim: bool,
}
impl ActionSpec {
    pub fn valid(&self) -> bool {
        self.cost > 0
            && self
                .effects
                .iter()
                .map(|e| e.key)
                .collect::<BTreeSet<_>>()
                .len()
                == self.effects.len()
    }
    pub fn applicable(&self, state: &WorldFacts) -> bool {
        self.preconditions.iter().all(|c| c.matches(state))
    }
    pub fn result(&self, state: &WorldFacts) -> WorldFacts {
        let mut next = state.clone();
        for effect in &self.effects {
            next.0.insert(effect.key, effect.value.clone());
        }
        next
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlannerLimits {
    pub max_depth: usize,
    pub max_nodes: usize,
    pub max_time_micros: u64,
}
impl Default for PlannerLimits {
    fn default() -> Self {
        Self {
            max_depth: 16,
            max_nodes: 2048,
            max_time_micros: 2000,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlanStop {
    Satisfied,
    NodeBudget,
    DepthBudget,
    TimeBudget,
    Unreachable,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanResult {
    pub steps: Vec<AssetUid>,
    pub complete: bool,
    pub expanded: usize,
    pub stop: PlanStop,
}
impl PlanResult {
    pub fn next(&self) -> Option<AssetUid> {
        self.steps.first().copied()
    }
}
#[derive(Clone, Debug, Default)]
pub struct GoapPlanner {
    cache: BTreeMap<(AssetUid, u64, WorldFacts, Vec<AssetUid>), PlanResult>,
    cache_capacity: usize,
}
#[derive(Clone, Debug, PartialEq, Eq)]
struct SearchNode {
    state: WorldFacts,
    steps: Vec<AssetUid>,
    cost: u64,
}
impl GoapPlanner {
    pub fn new(cache_capacity: usize) -> Self {
        Self {
            cache: BTreeMap::new(),
            cache_capacity,
        }
    }
    pub fn clear(&mut self) {
        self.cache.clear();
    }
    pub fn plan(
        &mut self,
        goal: AssetUid,
        revision: u64,
        initial: &WorldFacts,
        desired: &[Condition],
        actions: &[ActionSpec],
        limits: PlannerLimits,
    ) -> PlanResult {
        let key = (
            goal,
            revision,
            initial.clone(),
            actions.iter().map(|a| a.id).collect::<Vec<_>>(),
        );
        if let Some(result) = self.cache.get(&key) {
            return result.clone();
        }
        let result = Self::search(initial, desired, actions, limits);
        if self.cache_capacity > 0 {
            if self.cache.len() >= self.cache_capacity {
                if let Some(old) = self.cache.keys().next().cloned() {
                    self.cache.remove(&old);
                }
            }
            self.cache.insert(key, result.clone());
        }
        result
    }
    pub fn search(
        initial: &WorldFacts,
        desired: &[Condition],
        actions: &[ActionSpec],
        limits: PlannerLimits,
    ) -> PlanResult {
        let satisfied = |s: &WorldFacts| {
            desired
                .iter()
                .filter(|condition| condition.matches(s))
                .count()
        };
        if satisfied(initial) == desired.len() {
            return PlanResult {
                steps: Vec::new(),
                complete: true,
                expanded: 0,
                stop: PlanStop::Satisfied,
            };
        }
        let mut sorted: Vec<_> = actions.iter().filter(|a| a.valid()).collect();
        sorted.sort_by_key(|a| a.id);
        let mut frontier = BinaryHeap::<Reverse<(u64, usize, u64)>>::new();
        let mut nodes = vec![SearchNode {
            state: initial.clone(),
            steps: Vec::new(),
            cost: 0,
        }];
        let mut reached = BTreeMap::new();
        reached.insert(initial.clone(), 0u64);
        frontier.push(Reverse((0, 0, 0)));
        let start = Instant::now();
        let time_limit = Duration::from_micros(limits.max_time_micros);
        let mut expanded = 0;
        let mut deepest = false;
        let mut best = 0;
        let mut best_facts = satisfied(initial);
        let mut stopped = PlanStop::Unreachable;
        while let Some(Reverse((cost, _, index))) = frontier.pop() {
            if expanded >= limits.max_nodes {
                stopped = PlanStop::NodeBudget;
                break;
            }
            if limits.max_time_micros > 0 && start.elapsed() >= time_limit {
                stopped = PlanStop::TimeBudget;
                break;
            }
            let Some(node) = nodes.get(index as usize).cloned() else {
                continue;
            };
            if reached.get(&node.state) != Some(&cost) {
                continue;
            }
            expanded += 1;
            let known = satisfied(&node.state);
            if known > best_facts || (known == best_facts && node.cost < nodes[best].cost) {
                best = index as usize;
                best_facts = known;
            }
            if known == desired.len() {
                return PlanResult {
                    steps: node.steps,
                    complete: true,
                    expanded,
                    stop: PlanStop::Satisfied,
                };
            }
            if node.steps.len() >= limits.max_depth {
                deepest = true;
                continue;
            }
            for action in &sorted {
                if !action.applicable(&node.state) {
                    continue;
                }
                let state = action.result(&node.state);
                if state == node.state {
                    continue;
                }
                let Some(next_cost) = cost.checked_add(u64::from(action.cost)) else {
                    continue;
                };
                if reached.get(&state).is_some_and(|old| *old <= next_cost) {
                    continue;
                }
                reached.insert(state.clone(), next_cost);
                let mut steps = node.steps.clone();
                steps.push(action.id);
                let next = nodes.len();
                let depth = steps.len();
                nodes.push(SearchNode {
                    state,
                    steps,
                    cost: next_cost,
                });
                frontier.push(Reverse((next_cost, depth, next as u64)));
            }
        }
        if stopped == PlanStop::Unreachable && deepest {
            stopped = PlanStop::DepthBudget
        }
        PlanResult {
            steps: nodes[best].steps.clone(),
            complete: false,
            expanded,
            stop: stopped,
        }
    }
}
