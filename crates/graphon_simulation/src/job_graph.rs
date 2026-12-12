//! Bounded CPU dependency planning; workers and owner-thread state live in the host.
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct CpuJobKey {
    pub tick: u64,
    pub stage: u32,
    pub id: u64,
    pub sequence: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct CpuJobId(usize);
impl CpuJobId {
    pub fn index(self) -> usize {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CpuAccessScope {
    Resource(u64),
    /// Inclusive persistent entity/chunk bounds, within one component namespace.
    Entities {
        component: u64,
        first: u64,
        last: u64,
    },
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CpuAccessMode {
    Read,
    Write,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CpuJobAccess {
    pub scope: CpuAccessScope,
    pub mode: CpuAccessMode,
}

#[derive(Clone, Copy, Debug)]
pub struct CpuJobLimits {
    pub jobs: usize,
    pub accesses: usize,
    pub edges: usize,
    pub hazard_checks: usize,
}

impl Default for CpuJobLimits {
    fn default() -> Self {
        Self {
            jobs: 256,
            accesses: 1024,
            edges: 32768,
            hazard_checks: 262144,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CpuJobGraphError {
    JobLimit,
    AccessLimit,
    EdgeLimit,
    HazardCheckLimit,
    DuplicateKey,
    InvalidAccess,
    InvalidJob,
    Cycle,
}

#[derive(Default)]
struct JobNode {
    accesses: Range<usize>,
}

pub struct CpuJobGraph {
    limits: CpuJobLimits,
    keys: Vec<CpuJobKey>,
    nodes: Vec<JobNode>,
    accesses: Vec<CpuJobAccess>,
    explicit: Vec<(CpuJobId, CpuJobId)>,
    edges: Vec<(CpuJobId, CpuJobId)>,
    sorted: Vec<CpuJobId>,
    indegrees: Vec<usize>,
    ordered: Vec<CpuJobId>,
    batches: Vec<Range<usize>>,
}

impl CpuJobGraph {
    pub fn new(limits: CpuJobLimits) -> Self {
        Self {
            limits,
            keys: Vec::new(),
            nodes: Vec::new(),
            accesses: Vec::new(),
            explicit: Vec::new(),
            edges: Vec::new(),
            sorted: Vec::new(),
            indegrees: Vec::new(),
            ordered: Vec::new(),
            batches: Vec::new(),
        }
    }
    pub fn clear(&mut self) {
        self.keys.clear();
        self.nodes.clear();
        self.accesses.clear();
        self.explicit.clear();
        self.edges.clear();
        self.sorted.clear();
        self.indegrees.clear();
        self.ordered.clear();
        self.batches.clear();
    }
    pub fn add_job(
        &mut self,
        key: CpuJobKey,
        accesses: &[CpuJobAccess],
    ) -> Result<CpuJobId, CpuJobGraphError> {
        if self.keys.len() >= self.limits.jobs {
            return Err(CpuJobGraphError::JobLimit);
        }
        if accesses.len() > self.limits.accesses.saturating_sub(self.accesses.len()) {
            return Err(CpuJobGraphError::AccessLimit);
        }
        if self.keys.contains(&key) {
            return Err(CpuJobGraphError::DuplicateKey);
        }
        if accesses.iter().any(
            |a| matches!(a.scope, CpuAccessScope::Entities { first, last, .. } if first > last),
        ) {
            return Err(CpuJobGraphError::InvalidAccess);
        }
        self.ordered.clear();
        self.batches.clear();
        let id = CpuJobId(self.keys.len());
        let start = self.accesses.len();
        self.keys.push(key);
        self.accesses.extend_from_slice(accesses);
        self.nodes.push(JobNode {
            accesses: start..self.accesses.len(),
        });
        Ok(id)
    }
    pub fn add_dependency(
        &mut self,
        before: CpuJobId,
        after: CpuJobId,
    ) -> Result<(), CpuJobGraphError> {
        if before.0 >= self.nodes.len() || after.0 >= self.nodes.len() {
            return Err(CpuJobGraphError::InvalidJob);
        }
        if self.explicit.contains(&(before, after)) {
            return Ok(());
        }
        if self.explicit.len() >= self.limits.edges {
            return Err(CpuJobGraphError::EdgeLimit);
        }
        self.ordered.clear();
        self.batches.clear();
        self.explicit.push((before, after));
        Ok(())
    }
    /// Validate the complete DAG before exposing any dispatch batches. Conflicts
    /// follow canonical key order; an explicit reverse edge therefore forms a cycle.
    pub fn compile(&mut self) -> Result<(), CpuJobGraphError> {
        self.ordered.clear();
        self.batches.clear();
        let result = self.compile_inner();
        if result.is_err() {
            self.ordered.clear();
            self.batches.clear();
        }
        result
    }
    fn compile_inner(&mut self) -> Result<(), CpuJobGraphError> {
        self.sorted.clear();
        self.sorted.extend((0..self.keys.len()).map(CpuJobId));
        self.sorted.sort_unstable_by_key(|id| self.keys[id.0]);
        self.edges.clear();
        self.explicit.sort_unstable();
        self.edges.extend_from_slice(&self.explicit);
        let mut checks = 0;
        for i in 0..self.sorted.len() {
            for j in i + 1..self.sorted.len() {
                let before = self.sorted[i];
                let after = self.sorted[j];
                if self.conflicts(before, after, &mut checks)? {
                    // Duplicate explicit hazards do not consume additional edge budget.
                    if self.explicit.binary_search(&(before, after)).is_ok() {
                        continue;
                    }
                    if self.edges.len() >= self.limits.edges {
                        return Err(CpuJobGraphError::EdgeLimit);
                    }
                    self.edges.push((before, after));
                }
            }
        }
        self.indegrees.clear();
        self.indegrees.resize(self.keys.len(), 0);
        for &(_, after) in &self.edges {
            self.indegrees[after.0] += 1;
        }
        while self.ordered.len() < self.keys.len() {
            let start = self.ordered.len();
            for &id in &self.sorted {
                if self.indegrees[id.0] == 0 {
                    self.ordered.push(id);
                    self.indegrees[id.0] = usize::MAX;
                }
            }
            if self.ordered.len() == start {
                return Err(CpuJobGraphError::Cycle);
            }
            let end = self.ordered.len();
            self.batches.push(start..end);
            for &before in &self.ordered[start..end] {
                for &(source, after) in &self.edges {
                    if source == before {
                        self.indegrees[after.0] -= 1;
                    }
                }
            }
        }
        Ok(())
    }
    fn conflicts(
        &self,
        before: CpuJobId,
        after: CpuJobId,
        checks: &mut usize,
    ) -> Result<bool, CpuJobGraphError> {
        self.check_budget(checks)?;
        let a = &self.accesses[self.nodes[before.0].accesses.clone()];
        let b = &self.accesses[self.nodes[after.0].accesses.clone()];
        if a.iter()
            .chain(b)
            .any(|a| a.scope == CpuAccessScope::Unknown)
        {
            return Ok(true);
        }
        for left in a {
            for right in b {
                self.check_budget(checks)?;
                if left.mode == CpuAccessMode::Read && right.mode == CpuAccessMode::Read {
                    continue;
                }
                let overlaps = match (left.scope, right.scope) {
                    (CpuAccessScope::Resource(a), CpuAccessScope::Resource(b)) => a == b,
                    (
                        CpuAccessScope::Entities {
                            component: a,
                            first: af,
                            last: al,
                        },
                        CpuAccessScope::Entities {
                            component: b,
                            first: bf,
                            last: bl,
                        },
                    ) => a == b && af <= bl && bf <= al,
                    _ => false,
                };
                if overlaps {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }
    fn check_budget(&self, checks: &mut usize) -> Result<(), CpuJobGraphError> {
        if *checks >= self.limits.hazard_checks {
            return Err(CpuJobGraphError::HazardCheckLimit);
        }
        *checks += 1;
        Ok(())
    }
    pub fn ready_batches(&self) -> impl Iterator<Item = &[CpuJobId]> {
        self.batches
            .iter()
            .map(|range| &self.ordered[range.clone()])
    }
    /// Owner-thread commit after all waves, sorted by tick/stage/ID/sequence.
    /// Commands within each job retain their original sequence. Execution waves
    /// may differ: an unrelated high-ID job can run before a blocked low-ID job.
    pub fn commit_order(&self) -> &[CpuJobId] {
        if self.ordered.len() == self.keys.len() {
            &self.sorted
        } else {
            &[]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn key(id: u64) -> CpuJobKey {
        CpuJobKey {
            tick: 1,
            stage: 0,
            id,
            sequence: 0,
        }
    }
    fn access(mode: CpuAccessMode, scope: CpuAccessScope) -> CpuJobAccess {
        CpuJobAccess { mode, scope }
    }
    fn graph() -> CpuJobGraph {
        CpuJobGraph::new(CpuJobLimits::default())
    }

    #[test]
    fn raw_war_waw_are_ordered_but_readers_share_a_batch() {
        use CpuAccessMode::*;
        for (first, second, batches) in [
            (Write, Read, 2),
            (Read, Write, 2),
            (Write, Write, 2),
            (Read, Read, 1),
        ] {
            let mut g = graph();
            let a = g
                .add_job(key(1), &[access(first, CpuAccessScope::Resource(7))])
                .unwrap();
            let b = g
                .add_job(key(2), &[access(second, CpuAccessScope::Resource(7))])
                .unwrap();
            g.compile().unwrap();
            assert_eq!(g.ready_batches().count(), batches);
            assert_eq!(g.commit_order(), &[a, b]);
        }
    }
    #[test]
    fn independent_chunks_are_ready_together_and_overlap_waits() {
        let mut g = graph();
        let chunk = |first, last| {
            access(
                CpuAccessMode::Write,
                CpuAccessScope::Entities {
                    component: 9,
                    first,
                    last,
                },
            )
        };
        let a = g.add_job(key(1), &[chunk(0, 9)]).unwrap();
        let b = g.add_job(key(2), &[chunk(10, 19)]).unwrap();
        let c = g.add_job(key(3), &[chunk(9, 10)]).unwrap();
        g.compile().unwrap();
        assert_eq!(
            g.ready_batches().collect::<Vec<_>>(),
            vec![&[a, b][..], &[c][..]]
        );
    }
    #[test]
    fn explicit_cycles_and_hazard_cycles_are_rejected_before_dispatch() {
        let mut g = graph();
        let a = g.add_job(key(1), &[]).unwrap();
        let b = g.add_job(key(2), &[]).unwrap();
        g.add_dependency(a, b).unwrap();
        g.add_dependency(b, a).unwrap();
        assert_eq!(g.compile(), Err(CpuJobGraphError::Cycle));
        assert!(g.commit_order().is_empty());
        g.clear();
        let a = g
            .add_job(
                key(1),
                &[access(CpuAccessMode::Read, CpuAccessScope::Unknown)],
            )
            .unwrap();
        let b = g.add_job(key(2), &[]).unwrap();
        g.add_dependency(b, a).unwrap();
        assert_eq!(g.compile(), Err(CpuJobGraphError::Cycle));
    }
    #[test]
    fn canonical_keys_make_dispatch_and_commit_deterministic() {
        let mut g = graph();
        let c = g.add_job(key(3), &[]).unwrap();
        let a = g.add_job(key(1), &[]).unwrap();
        let b = g.add_job(key(2), &[]).unwrap();
        g.compile().unwrap();
        assert_eq!(g.ready_batches().next().unwrap(), &[a, b, c]);
        assert_eq!(g.commit_order(), &[a, b, c]);
    }
    #[test]
    fn canonical_commit_order_is_independent_of_ready_wave_order() {
        let mut g = graph();
        let a = g.add_job(key(1), &[]).unwrap();
        let b = g.add_job(key(2), &[]).unwrap();
        let c = g.add_job(key(3), &[]).unwrap();
        g.add_dependency(a, b).unwrap();
        g.compile().unwrap();
        assert_eq!(
            g.ready_batches().collect::<Vec<_>>(),
            vec![&[a, c][..], &[b][..]]
        );
        assert_eq!(g.commit_order(), &[a, b, c]);
    }
    #[test]
    fn repeated_frames_reuse_all_graph_buffers() {
        let mut g = graph();
        let mut capacities = Vec::new();
        for frame in 0..100 {
            g.clear();
            for id in 0..16 {
                g.add_job(
                    key(id),
                    &[access(CpuAccessMode::Write, CpuAccessScope::Resource(1))],
                )
                .unwrap();
            }
            g.compile().unwrap();
            let current = vec![
                g.keys.capacity(),
                g.nodes.capacity(),
                g.accesses.capacity(),
                g.explicit.capacity(),
                g.edges.capacity(),
                g.sorted.capacity(),
                g.indegrees.capacity(),
                g.ordered.capacity(),
                g.batches.capacity(),
            ];
            if frame == 0 {
                capacities = current;
            } else {
                assert_eq!(current, capacities);
            }
            assert_eq!(g.commit_order().len(), 16);
        }
    }
    #[test]
    fn limits_and_invalid_descriptors_fail_without_dispatch() {
        let mut g = CpuJobGraph::new(CpuJobLimits {
            jobs: 1,
            ..CpuJobLimits::default()
        });
        g.add_job(key(1), &[]).unwrap();
        assert_eq!(g.add_job(key(2), &[]), Err(CpuJobGraphError::JobLimit));
        assert_eq!(g.add_job(key(1), &[]), Err(CpuJobGraphError::JobLimit));
        let mut g = graph();
        g.add_job(key(1), &[]).unwrap();
        assert_eq!(g.add_job(key(1), &[]), Err(CpuJobGraphError::DuplicateKey));
        assert_eq!(
            g.add_job(
                key(2),
                &[access(
                    CpuAccessMode::Read,
                    CpuAccessScope::Entities {
                        component: 0,
                        first: 2,
                        last: 1
                    }
                )]
            ),
            Err(CpuJobGraphError::InvalidAccess)
        );
    }
    #[test]
    fn all_work_budgets_are_enforced_and_failure_hides_partial_plan() {
        for limits in [
            CpuJobLimits {
                edges: 0,
                ..CpuJobLimits::default()
            },
            CpuJobLimits {
                hazard_checks: 0,
                ..CpuJobLimits::default()
            },
        ] {
            let mut g = CpuJobGraph::new(limits);
            g.add_job(
                key(1),
                &[access(CpuAccessMode::Write, CpuAccessScope::Unknown)],
            )
            .unwrap();
            g.add_job(key(2), &[]).unwrap();
            let expected = if limits.edges == 0 {
                CpuJobGraphError::EdgeLimit
            } else {
                CpuJobGraphError::HazardCheckLimit
            };
            assert_eq!(g.compile(), Err(expected));
            assert!(g.ready_batches().next().is_none());
            assert!(g.commit_order().is_empty());
        }
        let mut g = CpuJobGraph::new(CpuJobLimits {
            accesses: 0,
            ..CpuJobLimits::default()
        });
        assert_eq!(
            g.add_job(
                key(1),
                &[access(CpuAccessMode::Read, CpuAccessScope::Resource(0))]
            ),
            Err(CpuJobGraphError::AccessLimit)
        );
    }
    #[test]
    fn unknown_access_is_a_barrier_and_mutation_invalidates_old_plan() {
        let mut g = graph();
        let a = g.add_job(key(1), &[]).unwrap();
        let b = g
            .add_job(
                key(2),
                &[access(CpuAccessMode::Read, CpuAccessScope::Unknown)],
            )
            .unwrap();
        let c = g.add_job(key(3), &[]).unwrap();
        g.compile().unwrap();
        assert_eq!(
            g.ready_batches().collect::<Vec<_>>(),
            vec![&[a][..], &[b][..], &[c][..]]
        );
        g.add_job(key(4), &[]).unwrap();
        assert!(g.commit_order().is_empty());
        assert!(g.ready_batches().next().is_none());
    }
}
