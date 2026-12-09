//! GPU execution of the fixed-step Tiny-NeDO schedule.
use std::sync::Arc;

use super::{
    multigrid::{GridCounts, MultigridCycle},
    schedule::{FixedTick, FrameClock, FrameReport, HookPoint, SolverCommand, StepPlan, SubstepContext},
    step_params::{StepMeshCounts, StepOptions},
    uniforms::{CapsuleSet, MAX_CAPSULES},
};
use crate::{
    gpu::{compute::ComputePipelines, pipelines::{stage_groups, Stage}, simulation_buffers::SimulationBuffers, weights::GpuWeights},
    DeformableBackend, DeformableSolverConfig,
};

struct BoundStage {
    stage: Stage,
    prediction: bool,
    groups: Vec<wgpu::BindGroup>,
}

/// The current and previous render-frame positions are GPU-resident vec4<f32> arrays.
pub struct PublishedGeometry<'a> {
    pub current: &'a wgpu::Buffer,
    pub previous: &'a wgpu::Buffer,
    pub vertices: u32,
}

/// Extensions may record dispatches at the same synchronization points as tinyNeDO.
/// Topology-changing operations must rebuild buffers/bindings outside the compute pass.
pub trait SolverHooks {
    fn encode(
        &mut self,
        _point: HookPoint,
        _tick: FixedTick,
        _context: SubstepContext,
        _pass: &mut wgpu::ComputePass<'_>,
        _buffers: &SimulationBuffers,
    ) {}

    /// Called outside compute passes, immediately before *each* GPU substep.
    /// A queue write here is ordered before the following substep submission;
    /// updating a live bind group mid-pass would be a data race.
    fn before_substep(&mut self, _tick: FixedTick, _substep: u32,
        _total_substeps: u32, _queue: &wgpu::Queue) -> Result<(), String> { Ok(()) }

    fn publish(&mut self, _geometry: PublishedGeometry<'_>, _report: FrameReport) {}
}

impl SolverHooks for () {}

/// One persistent scheduler per GPU instance. Borrows all bound resources.
pub struct GpuSolverScheduler<'a> {
    device: &'a wgpu::Device,
    queue: &'a wgpu::Queue,
    pipelines: &'a ComputePipelines,
    buffers: &'a SimulationBuffers,
    cycle: MultigridCycle<'a>,
    stages: Vec<BoundStage>,
}

impl<'a> GpuSolverScheduler<'a> {
    pub async fn new(
        device: &'a wgpu::Device,
        queue: &'a wgpu::Queue,
        pipelines: &'a ComputePipelines,
        buffers: &'a SimulationBuffers,
        weights: Arc<GpuWeights>,
    ) -> Result<Self, String> {
        let (vertices, clusters, supers) = buffers.counts();
        let cycle = MultigridCycle::new(device, pipelines, buffers, weights, GridCounts {
            vertices, clusters, supers,
        }).await?;
        use Stage::*;
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let stages = (|| {
            let mut result = Vec::new();
            for stage in [Prepare, HashClear, HashInsert, HashQuery, HashClearEE, HashInsertEE,
                HashQueryEE, BuildIndirect, DatInit, DatVtTrunc, DatEeTrunc, DatApplyPred,
                VertexGrad, ElasticGrad, TetElastic, VtContactGrad, EeContactGrad, DatApply,
                FinishStep]
            {
                result.push(Self::bind(device, pipelines, buffers, stage, stage == DatApplyPred)?);
                if matches!(stage, DatVtTrunc | DatEeTrunc) {
                    result.push(Self::bind(device, pipelines, buffers, stage, true)?);
                }
            }
            Ok::<_, String>(result)
        })();
        if let Some(error) = scope.pop().await {
            return Err(error.to_string());
        }
        Ok(Self { device, queue, pipelines, buffers, cycle, stages: stages? })
    }

    fn bind(
        device: &wgpu::Device,
        pipelines: &ComputePipelines,
        buffers: &SimulationBuffers,
        stage: Stage,
        prediction: bool,
    ) -> Result<BoundStage, String> {
        let pipeline = pipelines.get(stage);
        let specs = stage_groups(stage, pipelines.tier.fp16());
        let mut groups = Vec::new();
        for (layout, spec) in pipeline.groups.iter().zip(specs) {
            let entries = spec.iter().map(|entry| {
                let name = match entry.name {
                    "update_in" if prediction => "pred_disp",
                    "update_in" => "update_out",
                    name => name,
                };
                let buffer = buffers.lookup(name).ok_or_else(|| format!("missing solver buffer {name}"))?;
                Ok(wgpu::BindGroupEntry { binding: entry.binding, resource: buffer.as_entire_binding() })
            }).collect::<Result<Vec<_>, String>>()?;
            groups.push(device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("persistent solver bindings"),
                layout,
                entries: &entries,
            }));
        }
        Ok(BoundStage { stage, prediction, groups })
    }

    fn bind_stage(&self, pass: &mut wgpu::ComputePass<'_>, stage: Stage, prediction: bool) {
        let bound = self.stages.iter().find(|entry| entry.stage == stage && entry.prediction == prediction)
            .expect("complete solver binding table");
        pass.set_pipeline(&self.pipelines.get(stage).pipeline);
        for (index, group) in bound.groups.iter().enumerate() {
            pass.set_bind_group(index as u32, group, &[]);
        }
    }

    fn encode_step(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        plan: &StepPlan,
        tick: FixedTick,
        substep: u32,
        hooks: &mut impl SolverHooks,
    ) {
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("deformable fixed step"),
            ..Default::default()
        });
        plan.visit_substep(substep, |command| match command {
            SolverCommand::Direct(stage, groups) => {
                self.bind_stage(&mut pass, stage, stage == Stage::DatApplyPred);
                pass.dispatch_workgroups(groups, 1, 1);
            }
            SolverCommand::Indirect { stage, offset, prediction } => {
                self.bind_stage(&mut pass, stage, prediction);
                pass.dispatch_workgroups_indirect(self.buffers.get("indirect"), offset);
            }
            SolverCommand::NeuralCycle => self.cycle.encode(&mut pass),
            SolverCommand::CommitScale => self.cycle.commit_log_scale(&mut pass),
            SolverCommand::Hook(point, context) => hooks.encode(point, tick, context, &mut pass, self.buffers),
        });
    }

    pub fn geometry(&self) -> PublishedGeometry<'_> {
        PublishedGeometry {
            current: self.buffers.get("pos_curr"),
            previous: self.buffers.get("pos_prev"),
            vertices: self.buffers.counts().0,
        }
    }

    /// Samples input once per fixed tick. Each tick is submitted before uploading the next
    /// uniforms, so queue writes cannot overwrite earlier recorded dispatch parameters.
    /// Previous render positions are snapshotted once, including zero-tick frames.
    /// The renderer must consume published buffers on this queue, after these submissions.
    pub fn advance_frame(
        &self,
        clock: &mut FrameClock,
        config: &DeformableSolverConfig,
        elapsed: f64,
        broadphase_every: u32,
        mut inputs: impl FnMut(FixedTick) -> (StepOptions, CapsuleSet),
        hooks: &mut impl SolverHooks,
    ) -> Result<FrameReport, String> {
        if config.backend != DeformableBackend::Gpu {
            return Err("GPU solver requires GPU backend".into());
        }
        let counts = self.buffers.topology_counts();
        let capacity = self.buffers.config;
        let limit = self.device.limits().max_compute_workgroups_per_dimension;
        let mut snapshot = true;
        let report = clock.advance(config, elapsed, |tick| {
            let (mut options, capsules) = inputs(tick);
            if capsules.count > MAX_CAPSULES as u32 {
                return Err("capsule count exceeds capacity".into());
            }
            options.dt = tick.dt;
            options.substeps = config.substeps;
            options.num_capsules = capsules.count;
            let plan = StepPlan::new(counts, *config, capacity.hash_size, options.enable_ee, broadphase_every, limit)?;
            let (mut sim, dat) = options.pack(StepMeshCounts {
                verts: counts.vertices, faces: counts.faces, hinges: counts.hinges, edges: counts.edges,
            })?;
            sim.max_vt_pairs = capacity.max_vt_pairs;
            sim.ee_params[0] = capacity.max_ee_pairs;
            sim.hash_table_mask = capacity.hash_size - 1;
            self.buffers.update_uniforms(self.queue, &sim, &dat, &capsules)?;
            let mut encoder = self.device.create_command_encoder(&Default::default());
            if snapshot {
                self.buffers.snapshot_previous(&mut encoder);
                snapshot = false;
            }
            // Queue writes for collider interpolation are ordered by the
            // following submit. One submit per substep prevents the *next*
            // upload from overwriting the *previous* substep's buffer.
            for substep in 0..config.substeps {
                hooks.before_substep(tick, substep, config.substeps, self.queue)?;
                self.encode_step(&mut encoder, &plan, tick, substep, hooks);
                self.queue.submit([encoder.finish()]);
                encoder = self.device.create_command_encoder(&Default::default());
            }
            Ok(())
        })?;
        if snapshot {
            let mut encoder = self.device.create_command_encoder(&Default::default());
            self.buffers.snapshot_previous(&mut encoder);
            self.queue.submit([encoder.finish()]);
        }
        hooks.publish(self.geometry(), report);
        Ok(report)
    }
}

#[cfg(test)]
mod conformance;
