//! Adapter for the existing Behavior batch pool. No additional worker pool,
//! World reference or render-thread wait is introduced by this module.
use crate::background::{BatchError, BatchExecutor};
use graphon_alife::{Action, EvaluationError, EvaluationJob, JobExecutor, SerialExecutor};
use graphon_simulation::{
    CpuAccessMode, CpuAccessScope, CpuJobAccess, CpuJobGraph, CpuJobGraphError, CpuJobKey,
    CpuJobLimits,
};
use std::time::Instant;

#[path = "simulation_jobs.rs"]
pub mod simulation_jobs;
use simulation_jobs::CpuBatchScratch;

const MAX_EVALUATION_ITEMS: usize = 1_048_576;
const MAX_EVALUATION_CHUNKS: usize = 128;
const PARALLEL_MIN_NANOS: u128 = 120_000;

/// Kept by the simulation owner between ticks, including when its adapter is rebuilt.
pub struct AlifeExecutorScratch {
    graph: CpuJobGraph,
    chunks: Vec<graphon_simulation::CpuJobId>,
    chunk_size: usize,
    tagged: Vec<(graphon_simulation::CpuJobId, EvaluationJob)>,
    dispatch: CpuBatchScratch<EvaluationJob, Action>,
    results: Vec<Result<Action, BatchError>>,
    timing: EvaluationTiming,
}
impl Default for AlifeExecutorScratch {
    fn default() -> Self {
        Self {
            graph: CpuJobGraph::new(CpuJobLimits::default()),
            chunks: Vec::new(),
            chunk_size: 1,
            tagged: Vec::new(),
            dispatch: CpuBatchScratch::new(MAX_EVALUATION_ITEMS),
            results: Vec::new(),
            timing: EvaluationTiming::default(),
        }
    }
}
impl AlifeExecutorScratch {
    pub fn planned_chunks(&self) -> usize {
        self.graph.commit_order().len()
    }
    fn plan(&mut self, jobs: &[EvaluationJob], workers: usize) -> Result<(), CpuJobGraphError> {
        self.graph.clear();
        self.chunks.clear();
        let chunks = workers.saturating_mul(4).clamp(1, MAX_EVALUATION_CHUNKS);
        let chunk_size = jobs.len().div_ceil(chunks).max(1);
        self.chunk_size = chunk_size;
        for (index, chunk) in jobs.chunks(chunk_size).enumerate() {
            let first = index * chunk_size;
            let id = self.graph.add_job(
                CpuJobKey {
                    tick: chunk[0].commit_tick.get(),
                    stage: 0,
                    id: chunk[0].scheduled.agent.get(),
                    sequence: index as u32,
                },
                &[
                    CpuJobAccess {
                        mode: CpuAccessMode::Read,
                        scope: CpuAccessScope::Resource(0),
                    },
                    // This namespace describes private action-output slots, never
                    // live actor state. Claims/combat remain owner-thread commits.
                    CpuJobAccess {
                        mode: CpuAccessMode::Write,
                        scope: CpuAccessScope::Entities {
                            component: 0,
                            first: first as u64,
                            last: (first + chunk.len() - 1) as u64,
                        },
                    },
                ],
            )?;
            self.chunks.push(id);
        }
        self.graph.compile()
    }
}

/// Compare end-to-end costs per item. A slow dispatch must not inflate the
/// estimate of serial work and thereby select the pool indefinitely.
#[derive(Default)]
struct EvaluationTiming {
    serial: Option<u128>,
    parallel: Option<u128>,
    samples: u64,
}
impl EvaluationTiming {
    fn use_pool(&self, count: usize) -> bool {
        let Some(serial) = self.serial else {
            return false;
        };
        if serial.saturating_mul(count as u128) < PARALLEL_MIN_NANOS {
            return false;
        }
        let Some(parallel) = self.parallel else {
            return true;
        };
        // Refresh both estimates when the workload changes. Each probe runs
        // the batch once, just like any other tick.
        match self.samples % 32 {
            0 => false,
            1 => true,
            _ => parallel < serial,
        }
    }

    fn record(&mut self, parallel: bool, nanos: u128, count: usize) {
        if count == 0 {
            return;
        }
        let cost = nanos / count as u128;
        let slot = if parallel {
            &mut self.parallel
        } else {
            &mut self.serial
        };
        *slot = Some(slot.map_or(cost, |previous| {
            previous.saturating_mul(7).saturating_add(cost) / 8
        }));
        self.samples = self.samples.wrapping_add(1);
    }
}

pub struct AlifeBatchExecutor<'a> {
    pool: &'a BatchExecutor,
    force_workers: bool,
    serial_threshold: usize,
    scratch: AlifeExecutorScratch,
}

impl<'a> AlifeBatchExecutor<'a> {
    pub fn new(pool: &'a BatchExecutor, serial_threshold: usize) -> Self {
        Self {
            pool,
            force_workers: false,
            serial_threshold,
            scratch: AlifeExecutorScratch::default(),
        }
    }

    pub fn with_scratch(
        pool: &'a BatchExecutor,
        serial_threshold: usize,
        scratch: Vec<Result<Action, BatchError>>,
    ) -> Self {
        let mut executor = Self::new(pool, serial_threshold);
        executor.scratch.results = scratch;
        executor
    }
    pub fn into_scratch(self) -> Vec<Result<Action, BatchError>> {
        self.scratch.results
    }
    pub fn with_reusable_scratch(
        pool: &'a BatchExecutor,
        serial_threshold: usize,
        scratch: AlifeExecutorScratch,
    ) -> Self {
        Self {
            pool,
            force_workers: false,
            serial_threshold,
            scratch,
        }
    }
    pub fn into_reusable_scratch(self) -> AlifeExecutorScratch {
        self.scratch
    }
    /// Diagnostic A/B mode; not the default gameplay policy.
    pub fn force_workers(&mut self, force: bool) {
        self.force_workers = force;
    }
}

impl JobExecutor for AlifeBatchExecutor<'_> {
    fn execute<F>(
        &mut self,
        jobs: &mut Vec<EvaluationJob>,
        output: &mut Vec<Result<Action, EvaluationError>>,
        evaluate: F,
    ) where
        F: Fn(&EvaluationJob) -> Action + Send + Sync + 'static,
    {
        let count = jobs.len();
        let started = Instant::now();
        if self.pool.worker_count() <= 1
            || (!self.force_workers
                && (count <= self.serial_threshold || !self.scratch.timing.use_pool(count)))
        {
            self.scratch.graph.clear();
            SerialExecutor.execute(jobs, output, evaluate);
            self.scratch
                .timing
                .record(false, started.elapsed().as_nanos(), count);
            return;
        }
        if count > MAX_EVALUATION_ITEMS
            || self.scratch.plan(jobs, self.pool.worker_count()).is_err()
        {
            output.clear();
            output.extend(jobs.drain(..).map(|_| Err(EvaluationError::WorkerFailed)));
            return;
        }
        self.scratch.tagged.clear();
        // Handles are insertion indices, even when canonical ready order differs.
        for (index, job) in jobs.drain(..).enumerate() {
            let group = self.scratch.chunks[index / self.scratch.chunk_size];
            self.scratch.tagged.push((group, job));
        }
        let result = self.scratch.dispatch.execute(
            self.pool,
            &self.scratch.graph,
            &mut self.scratch.tagged,
            &mut self.scratch.results,
            move |job| evaluate(&job),
            self.force_workers,
        );
        if result.is_err() && self.scratch.results.len() != count {
            self.scratch.results.clear();
            self.scratch
                .results
                .resize_with(count, || Err(BatchError::Shutdown));
        }
        self.scratch.tagged.clear();
        output.clear();
        output.extend(
            self.scratch
                .results
                .drain(..)
                .map(|result| result.map_err(|_| EvaluationError::WorkerFailed)),
        );
        self.scratch
            .timing
            .record(true, started.elapsed().as_nanos(), count);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use graphon_alife::*;
    use std::time::Duration;

    #[test]
    fn adaptive_costs_keep_dispatch_overhead_out_of_serial_estimate() {
        let mut timing = EvaluationTiming::default();
        assert!(!timing.use_pool(4096));
        timing.record(false, 40_960, 4096);
        assert!(!timing.use_pool(4096));
        timing.record(true, 4_096_000, 4096);
        assert!(!timing.use_pool(4096));
        let mut expensive = EvaluationTiming::default();
        expensive.record(false, 4_096_000, 4096);
        assert!(expensive.use_pool(4096));
        expensive.record(true, 2_048_000, 4096);
        assert!(expensive.use_pool(4096));
        assert!(!expensive.use_pool(32));
        expensive.record(true, 40_960_000, 4096);
        assert!(!expensive.use_pool(4096));
    }

    fn fixture() -> SimulationRuntime {
        let config = SimulationConfig::try_new(SimulationSettings {
            enabled: true,
            seed: 912,
            ..Default::default()
        })
        .unwrap();
        let mut runtime = SimulationRuntime::new(config, AgentRegistry::default());
        for _ in 0..1024 {
            let agent = runtime
                .spawn(AssetUid::new(1).unwrap(), RegionId::new(1).unwrap(), 100.0)
                .unwrap();
            runtime
                .schedule(ScheduledJob {
                    agent,
                    due: SimulationTick::new(1),
                    priority: 0,
                    interval: 1,
                })
                .unwrap();
        }
        runtime
    }

    fn evaluate(job: &EvaluationJob) -> Action {
        let id = job.scheduled.agent.get();
        if id % 4 == 0 {
            let target = AgentId::new(id - 1).unwrap();
            if let Some(record) = job.snapshot.get(target).filter(|r| r.is_alive()) {
                return Action::Kill {
                    target,
                    expected_revision: record.revision,
                };
            }
        }
        Action::SetClaim(Some(ClaimKey {
            object: SmartObjectId::new(1).unwrap(),
            slot: (job.random(1, 0) % 32) as u32,
        }))
    }

    #[test]
    fn alife_graph_plan_and_scratch_survive_adapter_recreation() {
        let mut runtime = fixture();
        let pool = BatchExecutor::new(4);
        let mut scratch = AlifeExecutorScratch::default();
        let mut reports = Vec::new();
        for _ in 0..3 {
            let mut executor = AlifeBatchExecutor::with_reusable_scratch(&pool, 0, scratch);
            executor.force_workers(true);
            runtime
                .advance_into(
                    Duration::from_millis(100),
                    &mut executor,
                    evaluate,
                    &mut reports,
                )
                .unwrap();
            scratch = executor.into_reusable_scratch();
            assert!(scratch.planned_chunks() > 1);
        }
    }

    #[test]
    fn alife_serial_parallel_claim_death_parity() {
        let mut serial = fixture();
        let mut parallel = SimulationRuntime::restore(serial.checkpoint()).unwrap();
        let pool = BatchExecutor::new(4);
        let mut executor = AlifeBatchExecutor::new(&pool, 64);
        executor.force_workers(true);
        let mut a = Vec::new();
        let mut b = Vec::new();
        for _ in 0..10 {
            serial
                .advance_into(
                    Duration::from_millis(100),
                    &mut SerialExecutor,
                    evaluate,
                    &mut a,
                )
                .unwrap();
            parallel
                .advance_into(Duration::from_millis(100), &mut executor, evaluate, &mut b)
                .unwrap();
            assert_eq!(a, b);
            assert_eq!(serial.checkpoint(), parallel.checkpoint());
        }
    }

    #[test]
    #[ignore = "explicit A/B timing; run with --ignored --nocapture"]
    fn alife_parallel_ab_measurement() {
        fn heavy(job: &EvaluationJob) -> Action {
            let mut value = job.random(7, 0);
            for _ in 0..4096 {
                value =
                    std::hint::black_box(value.rotate_left(17).wrapping_mul(0x9e3779b97f4a7c15));
            }
            Action::SetLocation {
                region: job.actor().region,
                position: [(value & 65535) as f32, 0.0, 0.0],
            }
        }
        let mut serial = fixture();
        let mut parallel = SimulationRuntime::restore(serial.checkpoint()).unwrap();
        let pool = BatchExecutor::new(4);
        let mut executor = AlifeBatchExecutor::new(&pool, 0);
        executor.force_workers(true);
        let mut a = Vec::new();
        let mut b = Vec::new();
        let mut serial_ns = 0;
        let mut parallel_ns = 0;
        for i in 0..21 {
            serial
                .advance_into(
                    Duration::from_millis(100),
                    &mut SerialExecutor,
                    heavy,
                    &mut a,
                )
                .unwrap();
            parallel
                .advance_into(Duration::from_millis(100), &mut executor, heavy, &mut b)
                .unwrap();
            assert_eq!(a, b);
            assert_eq!(serial.checkpoint(), parallel.checkpoint());
            if i != 0 {
                serial_ns += serial.metrics().evaluate_nanos;
                parallel_ns += parallel.metrics().evaluate_nanos;
            }
        }
        println!("ALIFE_AB agents=1024 ticks=20 workers=4 serial_ns={serial_ns} parallel_ns={parallel_ns}");
    }
}
