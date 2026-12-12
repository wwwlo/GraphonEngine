use crate::{
    deterministic_random, AgentId, AgentRecord, AgentRegistry, AlifeError, AssetUid, ClaimKey,
    ClockCheckpoint, FactionId, RegionId, RegistryCheckpoint, RegistryError, ScheduledJob,
    Scheduler, SelectionScratch, SimulationConfig, SimulationTick, SquadId, TaskId, WorldClock,
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::{Duration, Instant};

const SCALE_ONE: u32 = 1_000_000;
pub const MAX_TIME_SCALE_PPM: u32 = 16 * SCALE_ONE;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RuntimeError {
    Clock(AlifeError),
    Registry(RegistryError),
    InvalidSchedule,
    InvalidScale,
    InvalidCheckpoint,
    Evaluation(EvaluationError),
}

impl From<AlifeError> for RuntimeError {
    fn from(error: AlifeError) -> Self {
        Self::Clock(error)
    }
}
impl From<RegistryError> for RuntimeError {
    fn from(error: RegistryError) -> Self {
        Self::Registry(error)
    }
}
impl std::fmt::Display for RuntimeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "A-Life runtime: {self:?}")
    }
}
impl std::error::Error for RuntimeError {}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    None,
    SetTarget(Option<AgentId>),
    SetTask(Option<TaskId>),
    SetClaim(Option<ClaimKey>),
    SetLocation {
        region: RegionId,
        position: [f32; 3],
    },
    SetMembership {
        faction: Option<FactionId>,
        squad: Option<SquadId>,
    },
    SetHealth(f32),
    Kill {
        target: AgentId,
        expected_revision: u64,
    },
    RemoveSelf,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Command {
    pub actor: AgentId,
    pub expected_revision: u64,
    pub action: Action,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EvaluationError {
    WorkerFailed,
    InvalidResultCount,
}

#[derive(Clone, Debug, Default)]
pub struct SimulationSnapshot {
    records: Vec<AgentRecord>,
}

impl SimulationSnapshot {
    pub fn get(&self, id: AgentId) -> Option<&AgentRecord> {
        self.records
            .binary_search_by_key(&id, |r| r.id)
            .ok()
            .map(|i| &self.records[i])
    }

    pub fn records(&self) -> &[AgentRecord] {
        &self.records
    }
}

#[derive(Clone, Debug)]
pub struct EvaluationJob {
    pub scheduled: ScheduledJob,
    pub commit_tick: SimulationTick,
    pub seed: u64,
    pub snapshot: Arc<SimulationSnapshot>,
}

impl EvaluationJob {
    pub fn actor(&self) -> &AgentRecord {
        self.snapshot
            .get(self.scheduled.agent)
            .expect("validated scheduled actor")
    }

    pub fn random(&self, purpose: u64, sequence: u64) -> u64 {
        // A delayed job observes the same logical RNG stream as its scheduled occurrence.
        deterministic_random(
            self.seed,
            self.scheduled.agent,
            self.scheduled.due,
            purpose,
            sequence,
        )
    }
}

/// Executor must drain jobs and return exactly one result per input, in input
/// order. The callback receives immutable owned snapshots, never World handles.
/// Invoke from the simulation owner, not a worker of the same pool.
pub trait JobExecutor {
    fn execute<F>(
        &mut self,
        jobs: &mut Vec<EvaluationJob>,
        output: &mut Vec<Result<Action, EvaluationError>>,
        evaluate: F,
    ) where
        F: Fn(&EvaluationJob) -> Action + Send + Sync + 'static;
}

#[derive(Default)]
pub struct SerialExecutor;

impl JobExecutor for SerialExecutor {
    fn execute<F>(
        &mut self,
        jobs: &mut Vec<EvaluationJob>,
        output: &mut Vec<Result<Action, EvaluationError>>,
        evaluate: F,
    ) where
        F: Fn(&EvaluationJob) -> Action + Send + Sync + 'static,
    {
        output.clear();
        output.extend(jobs.drain(..).map(|job| {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| evaluate(&job)))
                .map_err(|_| EvaluationError::WorkerFailed)
        }));
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct CommitEvent {
    pub tick: SimulationTick,
    pub sequence: u32,
    pub scheduled_tick: SimulationTick,
    pub command: Command,
    pub result: Result<(), RegistryError>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TickReport {
    pub tick: SimulationTick,
    pub events: Vec<CommitEvent>,
}

#[derive(Clone, Debug, Default)]
pub struct RuntimeMetrics {
    pub queue_depth: usize,
    pub due_jobs: usize,
    pub deferred_jobs: usize,
    pub evaluated_jobs: usize,
    pub oldest_due_age: u64,
    pub pending_ticks: u64,
    pub selection_nanos: u128,
    pub snapshot_nanos: u128,
    /// Number of AgentRecord clones copied into the immutable snapshot on the
    /// latest tick. Normally this is the dirty-record count after warm-up.
    pub snapshot_records_copied: usize,
    pub evaluate_nanos: u128,
    pub commit_nanos: u128,
    /// Number of scratch buffers whose capacity grew during the latest tick.
    /// This is a capacity proxy, not a count of all allocator calls.
    pub scratch_growths: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeCheckpoint {
    pub version: u32,
    pub config: SimulationConfig,
    pub registry: RegistryCheckpoint,
    pub clock: ClockCheckpoint,
    pub jobs: Vec<ScheduledJob>,
    pub paused: bool,
    pub scale_ppm: u32,
    pub scale_remainder: u32,
}

/// Headless owner-thread coordinator. Only pure evaluation may run elsewhere.
/// A tick advances after all workers return successfully and commands are
/// committed in the selected order. No wall-clock time enters game decisions.
pub struct SimulationRuntime {
    config: SimulationConfig,
    registry: AgentRegistry,
    clock: WorldClock,
    scheduler: Scheduler,
    paused: bool,
    single_step: bool,
    scale_ppm: u32,
    scale_remainder: u32,
    snapshot: Arc<SimulationSnapshot>,
    selected: Vec<ScheduledJob>,
    selection_scratch: SelectionScratch,
    jobs: Vec<EvaluationJob>,
    output: Vec<Result<Action, EvaluationError>>,
    commands: Vec<Command>,
    metrics: RuntimeMetrics,
}

impl SimulationRuntime {
    pub fn new(config: SimulationConfig, registry: AgentRegistry) -> Self {
        Self {
            config,
            registry,
            clock: WorldClock::new(&config),
            scheduler: Scheduler::default(),
            paused: false,
            single_step: false,
            scale_ppm: SCALE_ONE,
            scale_remainder: 0,
            snapshot: Arc::new(SimulationSnapshot::default()),
            selected: Vec::new(),
            selection_scratch: SelectionScratch::default(),
            jobs: Vec::new(),
            output: Vec::new(),
            commands: Vec::new(),
            metrics: RuntimeMetrics::default(),
        }
    }

    pub fn registry(&self) -> &AgentRegistry {
        &self.registry
    }
    pub fn relocate_objects(
        &mut self,
        from: RegionId,
        to: RegionId,
        updates: &[(AgentId, u64, [f32; 16])],
    ) -> Result<(), RegistryError> {
        self.registry.relocate_objects(from, to, updates)
    }
    pub fn register_resident_objects(
        &mut self,
        registrations: Vec<crate::SimulationObjectRegistration>,
    ) -> Result<Vec<AgentId>, RegistryError> {
        self.registry.register_resident_objects(registrations)
    }
    pub fn register_object(
        &mut self,
        kind: graphon_simulation::SimulationEntityKind,
        profile: graphon_simulation::SimulationProfile,
        state: crate::SimulationObjectState,
    ) -> Result<AgentId, RegistryError> {
        self.registry.register_object(kind, profile, state)
    }
    pub fn confirm_object_residency(
        &mut self,
        id: AgentId,
        resident: bool,
        transform: [f32; 16],
    ) -> Result<(), RegistryError> {
        self.registry
            .confirm_object_residency(id, resident, transform)
    }
    pub fn destroy_object(&mut self, id: AgentId) -> Result<(), RegistryError> {
        self.registry.destroy_object(id)
    }
    pub fn config(&self) -> SimulationConfig {
        self.config
    }
    pub(crate) fn registry_mut(&mut self) -> &mut AgentRegistry {
        &mut self.registry
    }
    pub fn clock(&self) -> &WorldClock {
        &self.clock
    }
    pub fn scheduler(&self) -> &Scheduler {
        &self.scheduler
    }
    pub fn metrics(&self) -> &RuntimeMetrics {
        &self.metrics
    }

    pub fn register(&mut self, agent: AgentRecord) -> Result<(), RegistryError> {
        self.registry.register(agent)
    }

    pub fn spawn(
        &mut self,
        archetype: AssetUid,
        region: RegionId,
        health: f32,
    ) -> Result<AgentId, RegistryError> {
        self.registry.spawn(archetype, region, health)
    }

    pub fn schedule(&mut self, job: ScheduledJob) -> Result<(), RuntimeError> {
        if job.due <= self.clock.tick()
            || !self.registry.get(job.agent).is_some_and(|r| r.is_alive())
        {
            return Err(RuntimeError::InvalidSchedule);
        }
        self.scheduler.schedule(job);
        Ok(())
    }

    pub(crate) fn set_job_interval(&mut self, agent: AgentId, interval: u64) -> bool {
        self.scheduler.set_interval(agent, interval)
    }
    pub fn cancel(&mut self, agent: AgentId) {
        self.scheduler.cancel(agent);
    }

    pub fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
    }
    /// Run exactly one pending logical tick, independent of pause and time
    /// scale. The step request is transient and never serialized.
    pub fn request_single_step(&mut self) {
        self.single_step = true;
    }
    pub fn paused(&self) -> bool {
        self.paused
    }

    /// Integer parts per million; 1_000_000 is normal speed. The carry
    /// preserves fractional nanoseconds across frame boundaries and scale changes.
    pub fn set_time_scale_ppm(&mut self, scale: u32) -> Result<(), RuntimeError> {
        if scale > MAX_TIME_SCALE_PPM {
            return Err(RuntimeError::InvalidScale);
        }
        self.scale_ppm = scale;
        Ok(())
    }

    pub fn checkpoint(&self) -> RuntimeCheckpoint {
        RuntimeCheckpoint {
            version: 1,
            config: self.config,
            registry: self.registry.checkpoint(),
            clock: self.clock.checkpoint(),
            jobs: self.scheduler.jobs().copied().collect(),
            paused: self.paused,
            scale_ppm: self.scale_ppm,
            scale_remainder: self.scale_remainder,
        }
    }

    pub fn restore(saved: RuntimeCheckpoint) -> Result<Self, RuntimeError> {
        if saved.version != 1
            || saved.scale_ppm > MAX_TIME_SCALE_PPM
            || saved.scale_remainder >= SCALE_ONE
        {
            return Err(RuntimeError::InvalidCheckpoint);
        }
        let mut runtime = Self::new(saved.config, AgentRegistry::restore(saved.registry)?);
        runtime.clock = WorldClock::restore(&saved.config, saved.clock)?;
        runtime.paused = saved.paused;
        runtime.scale_ppm = saved.scale_ppm;
        runtime.scale_remainder = saved.scale_remainder;
        let mut seen = std::collections::BTreeSet::new();
        for job in saved.jobs {
            if job.due == SimulationTick::ZERO
                || !seen.insert(job.agent)
                || !runtime
                    .registry
                    .get(job.agent)
                    .is_some_and(|r| r.is_alive())
            {
                return Err(RuntimeError::InvalidCheckpoint);
            }
            // Overdue jobs are valid and retain their original cursor.
            runtime.scheduler.schedule(job);
        }
        Ok(runtime)
    }

    fn accrue(&mut self, elapsed: Duration) -> Result<(), RuntimeError> {
        let scaled = elapsed
            .as_nanos()
            .checked_mul(u128::from(self.scale_ppm))
            .and_then(|n| n.checked_add(u128::from(self.scale_remainder)))
            .ok_or(AlifeError::TimeOverflow)?;
        let nanos = scaled / u128::from(SCALE_ONE);
        let seconds = u64::try_from(nanos / 1_000_000_000).map_err(|_| AlifeError::TimeOverflow)?;
        self.clock
            .accrue(Duration::new(seconds, (nanos % 1_000_000_000) as u32))?;
        self.scale_remainder = (scaled % u128::from(SCALE_ONE)) as u32;
        Ok(())
    }

    /// Accept all elapsed time; cap ticks/work rather than dropping time.
    /// On worker error, completed reports remain available; the failed tick
    /// remains pending. Retry with zero elapsed to avoid accruing time twice.
    pub fn advance_into<E, F>(
        &mut self,
        elapsed: Duration,
        executor: &mut E,
        evaluate: F,
        reports: &mut Vec<TickReport>,
    ) -> Result<(), RuntimeError>
    where
        E: JobExecutor,
        F: Fn(&EvaluationJob) -> Action + Send + Sync + 'static,
    {
        self.advance_with_observer(elapsed, executor, evaluate, reports, |_, _| {})
    }

    pub(crate) fn advance_with_observer<E, F, O>(
        &mut self,
        elapsed: Duration,
        executor: &mut E,
        evaluate: F,
        reports: &mut Vec<TickReport>,
        mut observer: O,
    ) -> Result<(), RuntimeError>
    where
        E: JobExecutor,
        F: Fn(&EvaluationJob) -> Action + Send + Sync + 'static,
        O: FnMut(&mut Self, SimulationTick),
    {
        reports.clear();
        let step = self.single_step;
        if !self.config.is_enabled() || !step && (self.paused || self.scale_ppm == 0) {
            return Ok(());
        }
        if step {
            self.clock
                .accrue(Duration::from_micros(self.config.tick_micros()))?;
        } else {
            self.accrue(elapsed)?;
        }
        let evaluate = Arc::new(evaluate);
        let limit = if step {
            1
        } else {
            self.config.settings().max_catch_up_ticks
        };
        for _ in 0..limit {
            let mut next_clock = self.clock.clone();
            let Some(tick) = next_clock.take_tick()? else {
                break;
            };
            let evaluate = Arc::clone(&evaluate);
            let report = self.run_tick(tick, executor, move |job| evaluate(job))?;
            self.clock = next_clock;
            self.metrics.pending_ticks = self.clock.pending_ticks();
            observer(self, tick);
            reports.push(report);
        }
        self.metrics.pending_ticks = self.clock.pending_ticks();
        if step {
            self.single_step = false;
        }
        Ok(())
    }

    fn run_tick<E, F>(
        &mut self,
        tick: SimulationTick,
        executor: &mut E,
        evaluate: F,
    ) -> Result<TickReport, RuntimeError>
    where
        E: JobExecutor,
        F: Fn(&EvaluationJob) -> Action + Send + Sync + 'static,
    {
        let capacities = [
            self.snapshot.records.capacity(),
            self.selected.capacity(),
            self.jobs.capacity(),
            self.output.capacity(),
            self.commands.capacity(),
            self.selection_scratch.capacity(),
        ];
        let selection_start = Instant::now();
        let selection = self.scheduler.select_into_with_stats(
            tick,
            self.config.settings().max_work_per_tick as usize,
            &mut self.selected,
            &mut self.selection_scratch,
        );
        let selection_nanos = selection_start.elapsed().as_nanos();
        let due_jobs = selection.due_jobs;
        let oldest_due_age = selection.oldest_due_age;

        self.jobs.clear();
        self.output.clear();
        self.commands.clear();

        let mut snapshot_nanos = 0u128;
        let mut snapshot_records_copied = 0usize;
        if !self.selected.is_empty() {
            let snapshot_start = Instant::now();
            // No executor is permitted to mutate this snapshot. If an
            // evaluator retained an Arc, allocate a fresh canonical buffer.
            let force_full = Arc::get_mut(&mut self.snapshot).is_none();
            if force_full {
                self.snapshot = Arc::new(SimulationSnapshot::default());
            }
            let snapshot = Arc::get_mut(&mut self.snapshot).expect("unique snapshot");
            snapshot_records_copied = self
                .registry
                .sync_snapshot_records(&mut snapshot.records, force_full);
            snapshot_nanos = snapshot_start.elapsed().as_nanos();

            self.jobs
                .extend(self.selected.iter().map(|scheduled| EvaluationJob {
                    scheduled: *scheduled,
                    commit_tick: tick,
                    seed: self.config.seed(),
                    snapshot: Arc::clone(&self.snapshot),
                }));
        }
        let evaluate_start = Instant::now();
        if !self.jobs.is_empty() {
            executor.execute(&mut self.jobs, &mut self.output, evaluate);
        }
        let evaluate_nanos = evaluate_start.elapsed().as_nanos();
        if !self.jobs.is_empty() || self.output.len() != self.selected.len() {
            self.jobs.clear();
            return Err(RuntimeError::Evaluation(
                EvaluationError::InvalidResultCount,
            ));
        }
        // Fail closed on any evaluation failure, before touching the registry,
        // queue cursors or clock. An evaluator has no external side effects.
        for (job, result) in self.selected.iter().zip(&self.output) {
            let action = (*result).map_err(RuntimeError::Evaluation)?;
            let record = self.snapshot.get(job.agent).expect("validated schedule");
            self.commands.push(Command {
                actor: job.agent,
                expected_revision: record.revision,
                action,
            });
        }
        let commit_start = Instant::now();
        for job in &self.selected {
            self.scheduler.complete(*job);
        }
        let mut events = Vec::with_capacity(self.commands.len());
        // All reads use the pre-commit snapshot (RAW/WAR barrier). Revision
        // preconditions and exclusive claim ownership resolve WAW at commit.
        for index in 0..self.commands.len() {
            let command = self.commands[index];
            let result = match command.action {
                Action::Kill {
                    target,
                    expected_revision,
                } if !self
                    .snapshot
                    .get(target)
                    .is_some_and(|record| record.revision == expected_revision) =>
                {
                    Err(RegistryError::StaleRevision)
                }
                _ => self.apply_owner_command(command),
            };
            events.push(CommitEvent {
                tick,
                sequence: index as u32,
                scheduled_tick: self.selected[index].due,
                command,
                result,
            });
        }
        let after = [
            self.snapshot.records.capacity(),
            self.selected.capacity(),
            self.jobs.capacity(),
            self.output.capacity(),
            self.commands.capacity(),
            self.selection_scratch.capacity(),
        ];
        self.metrics = RuntimeMetrics {
            queue_depth: self.scheduler.len(),
            due_jobs,
            deferred_jobs: due_jobs.saturating_sub(self.selected.len()),
            evaluated_jobs: self.selected.len(),
            oldest_due_age,
            pending_ticks: self.clock.pending_ticks(),
            selection_nanos,
            snapshot_nanos,
            snapshot_records_copied,
            evaluate_nanos,
            commit_nanos: commit_start.elapsed().as_nanos(),
            scratch_growths: capacities
                .iter()
                .zip(after)
                .filter(|(before, end)| **before < *end)
                .count(),
        };
        Ok(TickReport { tick, events })
    }

    /// Owner-thread mutations share the same validation as worker commands.
    /// Later World adapters can use this for immediate gameplay acknowledgements.
    pub fn apply_owner_command(&mut self, command: Command) -> Result<(), RegistryError> {
        let id = command.actor;
        let revision = command.expected_revision;
        self.registry.require_revision(id, revision)?;
        match command.action {
            Action::None => Ok(()),
            Action::SetTarget(target) => self.registry.set_target(id, revision, target),
            Action::SetTask(task) => self.registry.set_task(id, revision, task),
            Action::SetClaim(claim) => self.registry.set_claim(id, revision, claim),
            Action::SetLocation { region, position } => {
                self.registry.set_location(id, revision, region, position)
            }
            Action::SetMembership { faction, squad } => {
                self.registry.set_membership(id, revision, faction, squad)
            }
            Action::SetHealth(health) => {
                self.registry.set_health(id, revision, health)?;
                if health == 0.0 {
                    self.scheduler.cancel(id);
                }
                Ok(())
            }
            Action::Kill {
                target,
                expected_revision,
            } => {
                self.registry.kill(target, expected_revision)?;
                self.scheduler.cancel(target);
                Ok(())
            }
            Action::RemoveSelf => {
                self.registry.remove(id, revision)?;
                self.scheduler.cancel(id);
                Ok(())
            }
        }
    }
}
