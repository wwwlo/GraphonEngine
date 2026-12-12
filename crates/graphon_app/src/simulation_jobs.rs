//! Host-side ready-wave dispatch using the existing persistent Behavior pool.
use crate::background::{BatchError, BatchExecutor};
use graphon_simulation::{CpuJobGraph, CpuJobId};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CpuDispatchError {
    WorkLimit,
    InvalidPlan,
    WorkerFailed,
}

pub struct CpuBatchScratch<J, T> {
    pending: Vec<Option<J>>,
    groups: Vec<CpuJobId>,
    work: Vec<J>,
    indices: Vec<usize>,
    completed: Vec<Result<T, BatchError>>,
    ready: Vec<bool>,
    max_work_items: usize,
}

impl<J, T> CpuBatchScratch<J, T> {
    pub fn new(max_work_items: usize) -> Self {
        Self {
            pending: Vec::new(),
            groups: Vec::new(),
            work: Vec::new(),
            indices: Vec::new(),
            completed: Vec::new(),
            ready: Vec::new(),
            max_work_items,
        }
    }
    pub fn from_results(max_work_items: usize, completed: Vec<Result<T, BatchError>>) -> Self {
        Self {
            completed,
            ..Self::new(max_work_items)
        }
    }
    pub fn into_results(self) -> Vec<Result<T, BatchError>> {
        self.completed
    }
}

impl<J: Send + 'static, T: Send + 'static> CpuBatchScratch<J, T> {
    /// Multiple owned work items can belong to a graph chunk. Return slots retain
    /// input order; callers apply commands on the owner in canonical commit order.
    /// On worker failure later waves are cancelled, with Shutdown result slots.
    pub fn execute<F>(
        &mut self,
        pool: &BatchExecutor,
        graph: &CpuJobGraph,
        jobs: &mut Vec<(CpuJobId, J)>,
        output: &mut Vec<Result<T, BatchError>>,
        run: F,
        force_workers: bool,
    ) -> Result<(), CpuDispatchError>
    where
        F: Fn(J) -> T + Send + Sync + 'static,
    {
        output.clear();
        if jobs.len() > self.max_work_items {
            return Err(CpuDispatchError::WorkLimit);
        }
        if jobs
            .iter()
            .any(|(group, _)| group.index() >= graph.commit_order().len())
        {
            return Err(CpuDispatchError::InvalidPlan);
        }
        self.pending.clear();
        self.groups.clear();
        for (group, job) in jobs.drain(..) {
            self.groups.push(group);
            self.pending.push(Some(job));
            output.push(Err(BatchError::Shutdown));
        }
        let run = Arc::new(run);
        self.ready.resize(graph.commit_order().len(), false);
        for batch in graph.ready_batches() {
            self.work.clear();
            self.indices.clear();
            self.ready.fill(false);
            for group in batch {
                self.ready[group.index()] = true;
            }
            for (index, group) in self.groups.iter().enumerate() {
                if self.ready[group.index()] {
                    if let Some(job) = self.pending[index].take() {
                        self.indices.push(index);
                        self.work.push(job);
                    }
                }
            }
            let run = Arc::clone(&run);
            pool.run_jobs_into_mode(
                &mut self.work,
                move |job| run(job),
                &mut self.completed,
                force_workers,
            );
            let mut failed = false;
            for (index, result) in self.indices.iter().copied().zip(self.completed.drain(..)) {
                failed |= result.is_err();
                output[index] = result;
            }
            if failed {
                self.pending.clear();
                return Err(CpuDispatchError::WorkerFailed);
            }
        }
        self.pending.clear();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use graphon_simulation::*;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    fn key(id: u64) -> CpuJobKey {
        CpuJobKey {
            tick: 1,
            stage: 0,
            id,
            sequence: 0,
        }
    }
    #[test]
    fn dispatch_obeys_dependencies_and_preserves_input_slots() {
        let mut graph = CpuJobGraph::new(CpuJobLimits::default());
        let after = graph.add_job(key(2), &[]).unwrap();
        let before = graph.add_job(key(1), &[]).unwrap();
        graph.add_dependency(before, after).unwrap();
        graph.compile().unwrap();
        let completed = Arc::new(AtomicUsize::new(0));
        let state = Arc::clone(&completed);
        let pool = BatchExecutor::new(4);
        let mut scratch = CpuBatchScratch::new(8);
        let mut jobs = vec![(after, 2usize), (before, 1usize)];
        let mut output = Vec::new();
        scratch
            .execute(
                &pool,
                &graph,
                &mut jobs,
                &mut output,
                move |id| {
                    if id == 1 {
                        state.store(1, Ordering::SeqCst);
                    } else {
                        assert_eq!(state.load(Ordering::SeqCst), 1);
                    }
                    id
                },
                true,
            )
            .unwrap();
        assert!(jobs.is_empty());
        assert_eq!(output, vec![Ok(2), Ok(1)]);
    }
    #[test]
    fn panic_cancels_dependent_wave_and_scratch_can_be_reused() {
        let mut graph = CpuJobGraph::new(CpuJobLimits::default());
        let a = graph.add_job(key(1), &[]).unwrap();
        let b = graph.add_job(key(2), &[]).unwrap();
        graph.add_dependency(a, b).unwrap();
        graph.compile().unwrap();
        let pool = BatchExecutor::new(2);
        let mut scratch = CpuBatchScratch::new(8);
        let mut jobs = vec![(a, 1usize), (b, 2usize)];
        let mut output = Vec::new();
        assert_eq!(
            scratch.execute(
                &pool,
                &graph,
                &mut jobs,
                &mut output,
                |id| {
                    assert_ne!(id, 1);
                    id
                },
                true
            ),
            Err(CpuDispatchError::WorkerFailed)
        );
        assert_eq!(
            output,
            vec![Err(BatchError::Panic), Err(BatchError::Shutdown)]
        );
        jobs.extend([(a, 1), (b, 2)]);
        scratch
            .execute(&pool, &graph, &mut jobs, &mut output, |id| id, true)
            .unwrap();
        assert_eq!(output, vec![Ok(1), Ok(2)]);
    }
    #[test]
    fn invalid_plan_and_work_limit_do_not_drain_inputs() {
        let mut graph = CpuJobGraph::new(CpuJobLimits::default());
        let a = graph.add_job(key(1), &[]).unwrap();
        let pool = BatchExecutor::new(2);
        let mut scratch = CpuBatchScratch::new(1);
        let mut jobs = vec![(a, 1usize)];
        let mut output = Vec::new();
        assert_eq!(
            scratch.execute(&pool, &graph, &mut jobs, &mut output, |id| id, false),
            Err(CpuDispatchError::InvalidPlan)
        );
        assert_eq!(jobs.len(), 1);
        graph.compile().unwrap();
        jobs.push((a, 2));
        assert_eq!(
            scratch.execute(&pool, &graph, &mut jobs, &mut output, |id| id, false),
            Err(CpuDispatchError::WorkLimit)
        );
        assert_eq!(jobs.len(), 2);
    }
    #[test]
    fn independent_ready_chunks_use_existing_workers_concurrently() {
        let mut graph = CpuJobGraph::new(CpuJobLimits::default());
        let a = graph.add_job(key(1), &[]).unwrap();
        let b = graph.add_job(key(2), &[]).unwrap();
        graph.compile().unwrap();
        let pool = BatchExecutor::new(2);
        let mut scratch = CpuBatchScratch::new(8);
        let mut jobs = vec![(a, 1usize), (b, 2usize)];
        let mut output = Vec::new();
        let entered = Arc::new(AtomicUsize::new(0));
        scratch
            .execute(
                &pool,
                &graph,
                &mut jobs,
                &mut output,
                move |id| {
                    entered.fetch_add(1, Ordering::SeqCst);
                    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
                    while entered.load(Ordering::SeqCst) != 2
                        && std::time::Instant::now() < deadline
                    {
                        std::thread::yield_now();
                    }
                    assert_eq!(entered.load(Ordering::SeqCst), 2);
                    id
                },
                true,
            )
            .unwrap();
        assert_eq!(output, vec![Ok(1), Ok(2)]);
    }
    #[test]
    fn repeated_dispatch_reuses_host_buffers() {
        let mut graph = CpuJobGraph::new(CpuJobLimits::default());
        let id = graph.add_job(key(1), &[]).unwrap();
        graph.compile().unwrap();
        let pool = BatchExecutor::new(2);
        let mut scratch = CpuBatchScratch::new(32);
        let mut jobs = Vec::new();
        let mut output = Vec::new();
        let mut capacities = Vec::new();
        for frame in 0..30 {
            jobs.extend((0..32).map(|value| (id, value)));
            scratch
                .execute(
                    &pool,
                    &graph,
                    &mut jobs,
                    &mut output,
                    |value| value * 2,
                    true,
                )
                .unwrap();
            assert_eq!(
                output
                    .iter()
                    .map(|value| *value.as_ref().unwrap())
                    .collect::<Vec<_>>(),
                (0..32).map(|v| v * 2).collect::<Vec<_>>()
            );
            let current = vec![
                scratch.pending.capacity(),
                scratch.groups.capacity(),
                scratch.work.capacity(),
                scratch.indices.capacity(),
                scratch.completed.capacity(),
                scratch.ready.capacity(),
                jobs.capacity(),
                output.capacity(),
            ];
            if frame == 0 {
                capacities = current;
            } else {
                assert_eq!(current, capacities);
            }
        }
    }
}
