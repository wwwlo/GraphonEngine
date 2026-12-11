//! Three-level Tiny-NeDO V3 dispatch schedule.
//! Based on tinyNeDO step_sequence.js, Copyright 2026 wrong-nebula, Apache-2.0.
//! Modified: persistent Rust bind groups and checked dispatch dimensions.
use crate::gpu::{
    compute::ComputePipelines,
    pipelines::{stage_groups, Stage},
    simulation_buffers::SimulationBuffers,
    weights::GpuWeights,
};
use crate::solver::weights::WeightPrecision;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GridCounts {
    pub vertices: u32,
    pub clusters: u32,
    pub supers: u32,
}
impl GridCounts {
    pub fn schedule(self, limit: u32) -> Result<[(Stage, u32); 13], &'static str> {
        if self.vertices == 0
            || self.clusters == 0
            || self.supers == 0
            || self.supers > self.clusters
            || self.clusters > self.vertices
        {
            return Err("invalid V3 hierarchy");
        }
        let v = self.vertices.div_ceil(64);
        let c = self.clusters.div_ceil(64);
        let s = self.supers.div_ceil(64);
        let clear = u32::try_from((u64::from(self.supers) * 32).div_ceil(64))
            .map_err(|_| "super dispatch overflow")?;
        use Stage::*;
        let stages = [
            (NedoReduce, v),
            (NedoEncode, v),
            (NedoRestrict, v),
            (NedoCoarse1, c),
            (SuperClear, clear),
            (SuperRestrict, c),
            (SuperHop1, s),
            (SuperHop2, s),
            (SuperProlong, c),
            (NedoCoarse2, c),
            (NedoProlong, v),
            (NedoUpdate, v),
            (NedoFinish, v),
        ];
        if stages.iter().any(|&(_, n)| n > limit) {
            return Err("V-cycle dispatch limit");
        }
        Ok(stages)
    }
}
#[derive(Clone)]
struct BoundStage {
    stage: Stage,
    groups: Vec<wgpu::BindGroup>,
    workgroups: u32,
}

/// Bindings live independently from solver borrows so they can be reused across frames.
#[derive(Clone)]
pub struct MultigridCycleBindings {
    stages: Vec<BoundStage>,
    commit: BoundStage,
}

/// Borrows the exact buffers and pipelines it binds, preventing premature retirement.
/// Construct once per instance, then record iterations without allocating resources.
pub struct MultigridCycle<'a> {
    pipelines: &'a ComputePipelines,
    buffers: &'a SimulationBuffers,
    weights: Arc<GpuWeights>,
    stages: Vec<BoundStage>,
    commit: BoundStage,
}
impl<'a> MultigridCycle<'a> {
    pub async fn new(
        device: &wgpu::Device,
        pipelines: &'a ComputePipelines,
        buffers: &'a SimulationBuffers,
        weights: Arc<GpuWeights>,
        counts: GridCounts,
    ) -> Result<Self, String> {
        let fp16 = pipelines.tier.fp16();
        if weights.precision()
            != if fp16 {
                WeightPrecision::Fp16
            } else {
                WeightPrecision::Fp32
            }
        {
            return Err("weight precision mismatch".into());
        }
        if counts.vertices != buffers.counts().0
            || counts.clusters != buffers.counts().1
            || counts.supers != buffers.counts().2
            || fp16 != buffers.fp16()
        {
            return Err("buffer hierarchy or precision mismatch".into());
        }
        let schedule = counts.schedule(device.limits().max_compute_workgroups_per_dimension)?;
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let bind = |stage, n| -> Result<BoundStage, String> {
            let pipeline = pipelines.get(stage);
            let specs = stage_groups(stage, fp16);
            let mut groups = Vec::new();
            for (layout, spec) in pipeline.groups.iter().zip(specs) {
                let entries: Vec<_> = spec
                    .iter()
                    .map(|e| {
                        let buffer = match e.name {
                            "weights" | "weights_u32" => weights.buffer(),
                            "grad_in" => buffers.get("grad_u32"),
                            name => buffers
                                .lookup(name)
                                .ok_or_else(|| format!("missing buffer {name}"))?,
                        };
                        Ok(wgpu::BindGroupEntry {
                            binding: e.binding,
                            resource: buffer.as_entire_binding(),
                        })
                    })
                    .collect::<Result<_, String>>()?;
                groups.push(device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("V3 persistent bindings"),
                    layout,
                    entries: &entries,
                }));
            }
            Ok(BoundStage {
                stage,
                groups,
                workgroups: n,
            })
        };
        let stages: Result<Vec<_>, _> = schedule.into_iter().map(|(s, n)| bind(s, n)).collect();
        let commit = bind(Stage::DatCommitScale, 1);
        if let Some(e) = scope.pop().await {
            return Err(e.to_string());
        }
        Ok(Self {
            pipelines,
            buffers,
            weights,
            stages: stages?,
            commit: commit?,
        })
    }
    /// Snapshot once after GPU binding creation. Cloning the handles does not
    /// create new GPU bind groups.
    pub fn snapshot_bindings(&self) -> MultigridCycleBindings {
        MultigridCycleBindings {
            stages: self.stages.clone(),
            commit: self.commit.clone(),
        }
    }
    pub fn from_cached_bindings(
        pipelines: &'a ComputePipelines,
        buffers: &'a SimulationBuffers,
        weights: Arc<GpuWeights>,
        bindings: &MultigridCycleBindings,
    ) -> Self {
        Self {
            pipelines,
            buffers,
            weights,
            stages: bindings.stages.clone(),
            commit: bindings.commit.clone(),
        }
    }
    fn record(&self, pass: &mut wgpu::ComputePass<'_>, stage: &BoundStage) {
        pass.set_pipeline(&self.pipelines.get(stage.stage).pipeline);
        for (i, g) in stage.groups.iter().enumerate() {
            pass.set_bind_group(i as u32, g, &[]);
        }
        pass.dispatch_workgroups(stage.workgroups, 1, 1);
    }
    /// Input: grad_u32 (bit-compatible vec4<f32>), history, current log scale.
    /// Output: update_out and proposed log scale. DAT must accept the update before commit.
    pub fn encode(&self, pass: &mut wgpu::ComputePass<'_>) {
        for stage in &self.stages {
            self.record(pass, stage);
        }
    }
    /// Visit the actual dispatches without changing their ordering or pass boundaries.
    pub fn encode_observed(
        &self,
        pass: &mut wgpu::ComputePass<'_>,
        mut observe: impl FnMut(&mut wgpu::ComputePass<'_>, Stage, u32, bool),
    ) {
        for stage in &self.stages {
            observe(pass, stage.stage, stage.workgroups, true);
            self.record(pass, stage);
            observe(pass, stage.stage, stage.workgroups, false);
        }
    }

    pub fn commit_log_scale(&self, pass: &mut wgpu::ComputePass<'_>) {
        self.record(pass, &self.commit);
    }
    pub fn buffers(&self) -> &SimulationBuffers {
        self.buffers
    }
    pub fn weights(&self) -> &GpuWeights {
        &self.weights
    }
}
