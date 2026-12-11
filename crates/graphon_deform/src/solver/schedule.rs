//! Solver sequencing ported from tinyNeDO step_sequence.js (Apache-2.0).
//! Copyright 2026 wrong-nebula. Modified for typed Rust dispatch and fixed ticks.
//! Pinned upstream: d191873e9884e951caafde9fc64914d63d9a00c0.
use crate::{gpu::pipelines::Stage, DeformableSolverConfig};

pub const VT_ARGS: u64 = 0;
pub const EE_ARGS: u64 = 16;
pub const DEFAULT_MAX_STEPS_PER_FRAME: u32 = 8;
pub const MAX_STEPS_PER_FRAME: u32 = 32;

pub fn substep_dt(config: &DeformableSolverConfig) -> Result<f32, &'static str> {
    config.validate()?;
    Ok(config.fixed_dt / config.substeps as f32)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FixedTick {
    pub index: u64,
    pub dt: f64,
}

impl FixedTick {
    pub fn start_time(self) -> f64 {
        self.index as f64 * self.dt
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameReport {
    pub steps: u32,
    pub total_ticks: u64,
    pub pending_seconds: f64,
}

/// Spread independently clocked owner ticks over fast render frames. This
/// is a soft budget: owners two or more whole ticks behind bypass it. Never
/// execute before a fixed tick is due and never discard elapsed time here.
pub fn realtime_owner_slots(elapsed: f64, fixed_dt: f64, objects: usize) -> usize {
    if objects == 0 {
        return 0;
    }
    if !elapsed.is_finite() || !fixed_dt.is_finite() || fixed_dt <= 0.0 {
        return objects;
    }
    ((elapsed.max(0.0) / fixed_dt * objects as f64) - 1e-5)
        .ceil()
        .clamp(1.0, objects as f64) as usize
}

/// A bounded catch-up clock. Excess elapsed time is retained, never silently dropped.
/// Reset explicitly (construct a new clock) when changing fixed_dt or restarting a scene.
pub struct FrameClock {
    dt: f64,
    pending: f64,
    ticks: u64,
    max_steps: u32,
}

impl FrameClock {
    pub fn new(config: &DeformableSolverConfig, max_steps: u32) -> Result<Self, &'static str> {
        config.validate()?;
        if !(1..=MAX_STEPS_PER_FRAME).contains(&max_steps) {
            return Err("invalid max steps per frame");
        }
        Ok(Self {
            dt: f64::from(config.fixed_dt),
            pending: 0.0,
            ticks: 0,
            max_steps,
        })
    }

    /// Realtime-only budget. Keep fractional pending time and explicitly drop
    /// overdue ticks. Deterministic callers continue to use lossless advance.
    /// Returns accepted elapsed and discarded seconds before animation sampling.
    pub fn limit_realtime_elapsed(&mut self, elapsed: f64, steps: u32) -> (f64, f64) {
        let steps = steps.clamp(1, MAX_STEPS_PER_FRAME);
        self.max_steps = steps;
        if !elapsed.is_finite() || elapsed < 0.0 {
            return (elapsed, 0.0);
        }
        let cap = self.dt * f64::from(steps);
        let dropped_pending = if self.pending >= cap {
            let excess = (self.pending / self.dt).floor() * self.dt;
            self.pending -= excess;
            excess
        } else {
            0.0
        };
        let accepted = elapsed.min(cap);
        (accepted, dropped_pending + elapsed - accepted)
    }

    /// Accumulate real elapsed time even while GPU work or damage readback
    /// blocks execution. Bound debt to 250 ms (at least one fixed tick).
    /// Only genuine overload beyond the debt limit is reported as discarded.
    /// The caller subsequently advances with elapsed=0, or defers execution.
    pub fn queue_realtime_elapsed(
        &mut self,
        elapsed: f64,
        steps: u32,
    ) -> Result<f64, &'static str> {
        if !elapsed.is_finite() || elapsed < 0.0 || !(self.pending + elapsed).is_finite() {
            return Err("invalid elapsed time");
        }
        self.max_steps = steps.clamp(1, MAX_STEPS_PER_FRAME);
        let total = self.pending.max(0.0) + elapsed;
        let cap = 0.25f64.max(self.dt);
        self.pending = total.min(cap);
        Ok(total - self.pending)
    }

    /// Allocate work to this object, not to the render frame. A quiet object
    /// spends at most its due ticks; a delayed object may catch up when queue
    /// headroom exists. The queue-depth cap prevents a catch-up spiral.
    pub fn realtime_step_budget(
        &self,
        elapsed: f64,
        queue_depth: usize,
        remaining_extra: u32,
    ) -> u32 {
        let due = (((self.pending.max(0.0) + elapsed.max(0.0)) / self.dt) + 1e-10)
            .floor()
            .clamp(1.0, 4.0) as u32;
        let headroom = match queue_depth {
            0 => 4,
            1 => 3,
            2 => 2,
            _ => 1,
        };
        let adaptive = 1u32.saturating_add(remaining_extra);
        adaptive.min(headroom).min(due).max(1)
    }

    /// Whole overdue ticks, excluding fractional interpolation time.
    pub fn overdue_ticks(&self) -> u32 {
        ((self.pending.max(0.0) / self.dt) + 1e-10).floor() as u32
    }

    pub fn ready_steps(&self) -> u32 {
        ((self.pending / self.dt + 1e-10).floor().max(0.0) as u32).min(self.max_steps)
    }

    /// Observe the clock without consuming time or submitting a tick.
    pub fn report(&self) -> FrameReport {
        FrameReport {
            steps: 0,
            total_ticks: self.ticks,
            pending_seconds: self.pending.max(0.0),
        }
    }

    /// Submitted fixed ticks plus the unconsumed catch-up time.
    pub fn elapsed_time(&self) -> f64 {
        self.ticks as f64 * self.dt + self.pending.max(0.0)
    }

    /// The callback samples physics inputs at fixed tick time, not render time.
    /// On failure, completed ticks stay committed; the failed tick remains pending.
    pub fn advance(
        &mut self,
        config: &DeformableSolverConfig,
        elapsed: f64,
        mut step: impl FnMut(FixedTick) -> Result<(), String>,
    ) -> Result<FrameReport, String> {
        config.validate()?;
        if self.dt != f64::from(config.fixed_dt) {
            return Err("fixed_dt changed; recreate the clock".into());
        }
        if !elapsed.is_finite() || elapsed < 0.0 || !(self.pending + elapsed).is_finite() {
            return Err("invalid elapsed time".into());
        }
        self.pending += elapsed;
        let mut steps = 0;
        // Tolerate f64 accumulation error at an exact tick boundary.
        let epsilon = self.dt * 1e-10;
        while steps < self.max_steps && self.pending + epsilon >= self.dt {
            let next = self.ticks.checked_add(1).ok_or("tick counter exhausted")?;
            step(FixedTick {
                index: self.ticks,
                dt: self.dt,
            })?;
            self.pending -= self.dt;
            self.ticks = next;
            steps += 1;
        }
        Ok(FrameReport {
            steps,
            total_ticks: self.ticks,
            pending_seconds: self.pending.max(0.0),
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TopologyCounts {
    pub vertices: u32,
    pub faces: u32,
    pub hinges: u32,
    pub edges: u32,
    pub tets: u32,
    pub rod_segments: u32,
    pub rod_bends: u32,
    pub damage_faces: u32,
    pub damage_edges: u32,
    pub damage_hinges: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HookPoint {
    AfterPredict,
    AfterElastic,
    AfterContact,
    AfterApply,
    AfterSubstep,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SubstepContext {
    pub substep: u32,
    pub iteration: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SolverCommand {
    Direct(Stage, u32),
    Indirect {
        stage: Stage,
        offset: u64,
        prediction: bool,
    },
    NeuralCycle,
    CommitScale,
    Hook(HookPoint, SubstepContext),
}

#[derive(Clone, Copy, Debug)]
pub struct StepPlan {
    counts: TopologyCounts,
    config: DeformableSolverConfig,
    hash_groups: u32,
    enable_vt: bool,
    enable_ee: bool,
    broadphase_every: u32,
}

impl StepPlan {
    pub fn new(
        counts: TopologyCounts,
        config: DeformableSolverConfig,
        hash_size: u32,
        enable_ee: bool,
        broadphase_every: u32,
        dispatch_limit: u32,
    ) -> Result<Self, &'static str> {
        Self::new_with_contacts(
            counts,
            config,
            hash_size,
            true,
            enable_ee,
            broadphase_every,
            dispatch_limit,
        )
    }

    pub fn new_with_contacts(
        counts: TopologyCounts,
        config: DeformableSolverConfig,
        hash_size: u32,
        enable_vt: bool,
        enable_ee: bool,
        broadphase_every: u32,
        dispatch_limit: u32,
    ) -> Result<Self, &'static str> {
        config.validate()?;
        if counts.vertices == 0 || !hash_size.is_power_of_two() || dispatch_limit == 0 {
            return Err("invalid solver mesh or hash size");
        }
        if [
            counts.vertices,
            counts.faces,
            counts.hinges,
            counts.edges,
            counts.tets,
            counts.rod_segments,
            counts.rod_bends,
            counts.damage_faces,
            counts.damage_edges,
            counts.damage_hinges,
            hash_size,
        ]
        .iter()
        .any(|n| n.div_ceil(64) > dispatch_limit)
        {
            return Err("solver dispatch limit");
        }
        Ok(Self {
            counts,
            config,
            hash_groups: hash_size.div_ceil(64),
            enable_vt: enable_vt && counts.faces > 0,
            enable_ee: enable_ee && counts.edges > 0,
            broadphase_every,
        })
    }

    fn broadphase(&self, emit: &mut impl FnMut(SolverCommand)) {
        use SolverCommand::Direct;
        use Stage::*;
        emit(Direct(HashClear, self.hash_groups));
        if self.enable_vt {
            emit(Direct(HashInsert, self.counts.faces.div_ceil(64)));
            emit(Direct(HashQuery, self.counts.vertices.div_ceil(64)));
        }
        if self.enable_ee {
            emit(Direct(HashClearEE, self.hash_groups));
            emit(Direct(HashInsertEE, self.counts.edges.div_ceil(64)));
            emit(Direct(HashQueryEE, self.counts.edges.div_ceil(64)));
        }
        emit(Direct(BuildIndirect, 1));
    }

    fn dat(&self, prediction: bool, emit: &mut impl FnMut(SolverCommand)) {
        use SolverCommand::{Direct, Indirect};
        use Stage::*;
        let vertices = self.counts.vertices.div_ceil(64);
        emit(Direct(DatInit, vertices));
        if self.enable_vt {
            emit(Indirect {
                stage: DatVtTrunc,
                offset: VT_ARGS,
                prediction,
            });
        }
        if self.enable_ee {
            emit(Indirect {
                stage: DatEeTrunc,
                offset: EE_ARGS,
                prediction,
            });
        }
        emit(Direct(
            if prediction { DatApplyPred } else { DatApply },
            vertices,
        ));
    }

    /// Streams the schedule without allocating a dispatch list each tick.
    pub fn visit(&self, mut emit: impl FnMut(SolverCommand)) {
        for substep in 0..self.config.substeps {
            self.visit_substep(substep, &mut emit);
        }
    }

    pub fn visit_substep(&self, substep: u32, mut emit: impl FnMut(SolverCommand)) {
        use HookPoint::*;
        use SolverCommand::*;
        use Stage::*;
        let vertices = self.counts.vertices.div_ceil(64);
        assert!(substep < self.config.substeps);
        {
            let context = SubstepContext {
                substep,
                iteration: None,
            };
            emit(Direct(Prepare, vertices));
            self.broadphase(&mut emit);
            self.dat(true, &mut emit);
            emit(Hook(AfterPredict, context));
            for iteration in 0..self.config.iterations {
                let context = SubstepContext {
                    substep,
                    iteration: Some(iteration),
                };
                if self.broadphase_every > 0 && iteration % self.broadphase_every == 0 {
                    self.broadphase(&mut emit);
                }
                emit(Direct(VertexGrad, vertices));
                let elastic = self.counts.faces.max(self.counts.hinges);
                if elastic > 0 {
                    emit(Direct(ElasticGrad, elastic.div_ceil(64)));
                }
                if self.counts.tets > 0 {
                    emit(Direct(TetElastic, self.counts.tets.div_ceil(64)));
                }
                let rods = self.counts.rod_segments.max(self.counts.rod_bends);
                if rods > 0 {
                    emit(Direct(RodElastic, rods.div_ceil(64)));
                }
                emit(Hook(AfterElastic, context));
                if self.enable_vt {
                    emit(Indirect {
                        stage: VtContactGrad,
                        offset: VT_ARGS,
                        prediction: false,
                    });
                }
                if self.enable_ee {
                    emit(Indirect {
                        stage: EeContactGrad,
                        offset: EE_ARGS,
                        prediction: false,
                    });
                }
                emit(Hook(AfterContact, context));
                emit(NeuralCycle);
                self.dat(false, &mut emit);
                emit(Hook(AfterApply, context));
                emit(CommitScale);
            }
            if self.counts.rod_bends > 0 {
                emit(Direct(RodTwistGrad, self.counts.rod_bends.div_ceil(64)));
            }
            if self.counts.rod_segments > 0 {
                emit(Direct(RodOrient, self.counts.rod_segments.div_ceil(64)));
            }
            emit(Direct(FinishStep, vertices));
            if self.counts.damage_faces > 0 {
                emit(Direct(TearPlastic, self.counts.damage_faces.div_ceil(64)));
            }
            if self.counts.damage_edges > 0 {
                emit(Direct(TearEdges, self.counts.damage_edges.div_ceil(64)));
            }
            if self.counts.damage_hinges > 0 {
                emit(Direct(TearHinges, self.counts.damage_hinges.div_ceil(64)));
            }
            emit(Hook(AfterSubstep, context));
        }
    }
}
