//! Three-level Tiny-NeDO V3 dispatch schedule.
//! Based on tinyNeDO step_sequence.js, Copyright 2026 wrong-nebula, Apache-2.0.
//! Modified: persistent Rust bind groups and checked dispatch dimensions.
use crate::gpu::{
    compute::ComputePipelines,
    multigrid_publish::{stage_offset, GpuMultigridPublication},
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
        self.schedule_for(limit, true, true)
    }
    fn schedule_for(
        self,
        limit: u32,
        cooperative_hops: bool,
        cooperative_update: bool,
    ) -> Result<[(Stage, u32); 13], &'static str> {
        if limit == 0
            || self.vertices == 0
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
        let ch = if cooperative_hops {
            self.clusters.div_ceil(8).min(limit)
        } else {
            c
        };
        let sh = if cooperative_hops {
            self.supers.div_ceil(8).min(limit)
        } else {
            s
        };
        let clear = u32::try_from((u64::from(self.supers) * 32).div_ceil(64))
            .map_err(|_| "super dispatch overflow")?;
        use Stage::*;
        let stages = [
            (NedoReduce, v),
            (NedoEncode, v),
            (NedoRestrict, v),
            (NedoCoarse1, ch),
            (SuperClear, clear),
            (SuperRestrict, c),
            (SuperHop1, sh),
            (SuperHop2, sh),
            (SuperProlong, c),
            (NedoCoarse2, ch),
            (NedoProlong, v),
            (
                NedoUpdate,
                if cooperative_update {
                    self.vertices.div_ceil(8).min(limit)
                } else {
                    v
                },
            ),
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
    stages: Arc<[BoundStage]>,
    commit: Arc<BoundStage>,
    indirect: Option<wgpu::Buffer>,
}

/// Borrows the exact buffers and pipelines it binds, preventing premature retirement.
/// Construct once per instance, then record iterations without allocating resources.
pub struct MultigridCycle<'a> {
    pipelines: &'a ComputePipelines,
    buffers: &'a SimulationBuffers,
    weights: Arc<GpuWeights>,
    stages: Arc<[BoundStage]>,
    commit: Arc<BoundStage>,
    indirect: Option<wgpu::Buffer>,
}
impl<'a> MultigridCycle<'a> {
    pub async fn new(
        device: &wgpu::Device,
        pipelines: &'a ComputePipelines,
        buffers: &'a SimulationBuffers,
        weights: Arc<GpuWeights>,
        counts: GridCounts,
    ) -> Result<Self, String> {
        Self::new_impl(device, pipelines, buffers, weights, counts, None).await
    }

    /// Uses the same production neural kernels and binding schemas, but reads
    /// active graph sizes and adjacency from GPU-published topology. Scratch
    /// must have been reserved for the worst-case topology capacity.
    pub async fn new_gpu_rebuilt(
        device: &wgpu::Device,
        pipelines: &'a ComputePipelines,
        buffers: &'a SimulationBuffers,
        weights: Arc<GpuWeights>,
        publication: &GpuMultigridPublication,
    ) -> Result<Self, String> {
        let counts = publication.capacity_counts(buffers, pipelines)?;
        Self::new_impl(
            device,
            pipelines,
            buffers,
            weights,
            counts,
            Some(publication),
        )
        .await
    }

    async fn new_impl(
        device: &wgpu::Device,
        pipelines: &'a ComputePipelines,
        buffers: &'a SimulationBuffers,
        weights: Arc<GpuWeights>,
        counts: GridCounts,
        publication: Option<&GpuMultigridPublication>,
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
        if (publication.is_none()
            && (counts.vertices != buffers.counts().0
                || counts.clusters != buffers.counts().1
                || counts.supers != buffers.counts().2))
            || fp16 != buffers.fp16()
        {
            return Err("buffer hierarchy or precision mismatch".into());
        }
        let schedule = counts.schedule_for(
            device.limits().max_compute_workgroups_per_dimension,
            pipelines.cooperative_hops,
            pipelines.cooperative_update,
        )?;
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
                            name => publication
                                .and_then(|p| p.lookup(name))
                                .or_else(|| buffers.lookup(name))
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
        let stages: Result<Vec<_>, _> = schedule
            .into_iter()
            .filter(|(stage, _)| {
                !pipelines.fused_neural
                    || !matches!(stage, Stage::NedoRestrict | Stage::NedoProlong)
            })
            .filter(|(stage, _)| {
                !pipelines.fused_super || !matches!(stage, Stage::SuperClear | Stage::SuperRestrict)
            })
            .map(|(s, n)| {
                bind(
                    s,
                    if s == Stage::NedoEncode && pipelines.cooperative_encode {
                        counts
                            .vertices
                            .div_ceil(8)
                            .min(device.limits().max_compute_workgroups_per_dimension)
                    } else {
                        n
                    },
                )
            })
            .collect();
        let commit = bind(Stage::DatCommitScale, 1);
        if let Some(e) = scope.pop().await {
            return Err(e.to_string());
        }
        Ok(Self {
            pipelines,
            buffers,
            weights,
            stages: stages?.into(),
            commit: Arc::new(commit?),
            indirect: publication.map(|p| p.indirect().clone()),
        })
    }
    /// Snapshot once after GPU binding creation. Cloning the handles does not
    /// create new GPU bind groups.
    pub fn snapshot_bindings(&self) -> MultigridCycleBindings {
        MultigridCycleBindings {
            stages: self.stages.clone(),
            commit: self.commit.clone(),
            indirect: self.indirect.clone(),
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
            indirect: bindings.indirect.clone(),
        }
    }
    fn record(&self, pass: &mut wgpu::ComputePass<'_>, stage: &BoundStage) {
        pass.set_pipeline(&self.pipelines.get(stage.stage).pipeline);
        for (i, g) in stage.groups.iter().enumerate() {
            pass.set_bind_group(i as u32, g, &[]);
        }
        if let (Some(indirect), Some(offset)) = (&self.indirect, stage_offset(stage.stage)) {
            pass.dispatch_workgroups_indirect(indirect, offset);
        } else {
            pass.dispatch_workgroups(stage.workgroups, 1, 1);
        }
    }
    /// Input: grad_u32 (bit-compatible vec4<f32>), history, current log scale.
    /// Output: update_out and proposed log scale. DAT must accept the update before commit.
    pub fn encode(&self, pass: &mut wgpu::ComputePass<'_>) {
        for stage in self.stages.iter() {
            self.record(pass, stage);
        }
    }
    /// Visit the dispatches without changing ordering or pass boundaries.
    /// GPU-rebuilt mode reports reserved workgroup estimates; the actual
    /// indirect dimensions are generated on the device.
    pub fn encode_observed(
        &self,
        pass: &mut wgpu::ComputePass<'_>,
        mut observe: impl FnMut(&mut wgpu::ComputePass<'_>, Stage, u32, bool),
    ) {
        for stage in self.stages.iter() {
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

#[cfg(test)]
mod cooperative_schedule_tests {
    use super::*;

    #[test]
    fn cooperative_hops_cover_partial_tiles() {
        for clusters in [1u32, 7, 8, 9, 63, 64, 65] {
            let counts = GridCounts {
                vertices: clusters * 4,
                clusters,
                supers: clusters.div_ceil(4),
            };
            let schedule = counts.schedule(65535).unwrap();
            let groups = |stage| schedule.iter().find(|(s, _)| *s == stage).unwrap().1;
            assert_eq!(groups(Stage::NedoCoarse1), clusters.div_ceil(8));
            assert_eq!(groups(Stage::NedoCoarse2), clusters.div_ceil(8));
            assert_eq!(groups(Stage::SuperHop1), counts.supers.div_ceil(8));
            assert_eq!(groups(Stage::SuperHop2), counts.supers.div_ceil(8));
            assert_eq!(groups(Stage::SuperRestrict), clusters.div_ceil(64));
            assert_eq!(groups(Stage::NedoUpdate), counts.vertices.div_ceil(8));
        }
    }

    #[test]
    fn cooperative_hops_stride_when_dispatch_is_capped() {
        let counts = GridCounts {
            vertices: 512,
            clusters: 127,
            supers: 11,
        };
        let limit = 8;
        let schedule = counts.schedule(limit).unwrap();
        let groups = schedule
            .iter()
            .find(|(s, _)| *s == Stage::NedoCoarse1)
            .unwrap()
            .1;
        assert_eq!(groups, limit);
        // Mirror the shader's workgroup-stride loop and prove exact coverage.
        let mut visits = vec![0u32; counts.clusters as usize];
        for group in 0..groups {
            let mut first = group * 8;
            while first < counts.clusters {
                for tile in 0..8 {
                    if first + tile < counts.clusters {
                        visits[(first + tile) as usize] += 1;
                    }
                }
                first += groups * 8;
            }
        }
        assert!(visits.iter().all(|n| *n == 1));
        assert!(counts.schedule(0).is_err());
        assert!(counts.schedule(7).is_err());
        let baseline = counts.schedule_for(limit, false, false).unwrap();
        assert_eq!(
            baseline
                .iter()
                .find(|(s, _)| *s == Stage::NedoCoarse1)
                .unwrap()
                .1,
            2
        );
    }
}
