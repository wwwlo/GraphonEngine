//! Adapter for the existing Behavior batch pool. No additional worker pool,
//! World reference or render-thread wait is introduced by this module.
use crate::background::{BatchError, BatchExecutor};
use graphon_alife::{Action, EvaluationError, EvaluationJob, JobExecutor, SerialExecutor};

pub struct AlifeBatchExecutor<'a> {
    pool: &'a BatchExecutor,
    force_workers: bool,
    serial_threshold: usize,
    scratch: Vec<Result<Action, BatchError>>,
}

impl<'a> AlifeBatchExecutor<'a> {
    pub fn new(pool: &'a BatchExecutor, serial_threshold: usize) -> Self {
        Self {
            pool,
            force_workers: false,
            serial_threshold,
            scratch: Vec::new(),
        }
    }

    pub fn with_scratch(pool:&'a BatchExecutor,serial_threshold:usize,scratch:Vec<Result<Action,BatchError>>)->Self{
        Self{pool,force_workers:false,serial_threshold,scratch}
    }
    pub fn into_scratch(self)->Vec<Result<Action,BatchError>>{self.scratch}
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
    ) where F: Fn(&EvaluationJob) -> Action + Send + Sync + 'static {
        if self.pool.worker_count() <= 1
            || (!self.force_workers && jobs.len() <= self.serial_threshold)
        {
            SerialExecutor.execute(jobs, output, evaluate);
            return;
        }
        // BatchExecutor chunks owned jobs and guarantees submission-order
        // results. Do not call it from its own worker or the render thread.
        self.pool.run_jobs_into_mode(
            jobs, move |job| evaluate(&job), &mut self.scratch, self.force_workers,
        );
        output.clear();
        output.extend(self.scratch.drain(..).map(|result| {
            result.map_err(|_| EvaluationError::WorkerFailed)
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use graphon_alife::*;
    use std::time::Duration;

    fn fixture() -> SimulationRuntime {
        let config = SimulationConfig::try_new(SimulationSettings {
            enabled: true,
            seed: 912,
            ..Default::default()
        }).unwrap();
        let mut runtime = SimulationRuntime::new(config, AgentRegistry::default());
        for _ in 0..1024 {
            let agent = runtime.spawn(AssetUid::new(1).unwrap(), RegionId::new(1).unwrap(), 100.0).unwrap();
            runtime.schedule(ScheduledJob {
                agent, due: SimulationTick::new(1), priority: 0, interval: 1,
            }).unwrap();
        }
        runtime
    }

    fn evaluate(job: &EvaluationJob) -> Action {
        let id = job.scheduled.agent.get();
        if id % 4 == 0 {
            let target = AgentId::new(id - 1).unwrap();
            if let Some(record) = job.snapshot.get(target).filter(|r| r.is_alive()) {
                return Action::Kill { target, expected_revision: record.revision };
            }
        }
        Action::SetClaim(Some(ClaimKey {
            object: SmartObjectId::new(1).unwrap(),
            slot: (job.random(1, 0) % 32) as u32,
        }))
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
            serial.advance_into(Duration::from_millis(100), &mut SerialExecutor, evaluate, &mut a).unwrap();
            parallel.advance_into(Duration::from_millis(100), &mut executor, evaluate, &mut b).unwrap();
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
                value = std::hint::black_box(value.rotate_left(17).wrapping_mul(0x9e3779b97f4a7c15));
            }
            Action::SetLocation { region: job.actor().region, position: [(value & 65535) as f32, 0.0, 0.0] }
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
            serial.advance_into(Duration::from_millis(100), &mut SerialExecutor, heavy, &mut a).unwrap();
            parallel.advance_into(Duration::from_millis(100), &mut executor, heavy, &mut b).unwrap();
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
