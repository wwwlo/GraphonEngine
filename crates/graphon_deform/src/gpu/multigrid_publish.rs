//! Publishes committed GPU topology graphs in the native tinyNeDO SoA ABI.
//! Counts, uniforms and dispatch dimensions are derived on the device.
use super::{
    compute::ComputePipelines, dynamic_topology::GpuTopologyRebuild,
    multigrid_rebuild::GraphLayout, simulation_buffers::SimulationBuffers,
};
use crate::gpu::pipelines::Stage;
use crate::solver::multigrid::GridCounts;
use std::collections::BTreeMap;
use wgpu::util::DeviceExt;

const ROW: u64 = 4;
pub(crate) const INDIRECT_WORDS: u64 = 13 * 3;
pub(crate) fn stage_offset(stage: Stage) -> Option<u64> {
    use Stage::*;
    let slot = match stage {
        NedoReduce => 0,
        NedoEncode => 1,
        NedoRestrict => 2,
        NedoCoarse1 => 3,
        SuperClear => 4,
        SuperRestrict => 5,
        SuperHop1 => 6,
        SuperHop2 => 7,
        SuperProlong => 8,
        NedoCoarse2 => 9,
        NedoProlong => 10,
        NedoUpdate => 11,
        NedoFinish => 12,
        _ => return None,
    };
    Some(slot * 12)
}

struct CopyRange {
    source: wgpu::Buffer,
    offset: u64,
    name: &'static str,
}

pub struct GpuMultigridPublication {
    layout: GraphLayout,
    flags: u32,
    fp16: bool,
    buffers: BTreeMap<&'static str, wgpu::Buffer>,
    copies: Vec<CopyRange>,
    conditional_copies: [(wgpu::ComputePipeline, wgpu::BindGroup); 3],
    indirect: wgpu::Buffer,
    pipeline: wgpu::ComputePipeline,
    bind: wgpu::BindGroup,
}
impl GpuMultigridPublication {
    fn flags(p: &ComputePipelines) -> u32 {
        u32::from(p.cooperative_hops)
            | (u32::from(p.cooperative_update) << 1)
            | (u32::from(p.cooperative_encode) << 2)
    }
    pub async fn new(
        device: &wgpu::Device,
        topology: &GpuTopologyRebuild,
        layout: GraphLayout,
        pipelines: &ComputePipelines,
    ) -> Result<Self, String> {
        layout.validate(device)?;
        let limit = device.limits().max_compute_workgroups_per_dimension;
        // Every level can have as many nodes as the finest level (e.g. isolated
        // vertices); check even the non-fused SuperClear schedule.
        if layout.vertices.div_ceil(2) > limit {
            return Err("GPU hierarchy capacity exceeds indirect dispatch limit".into());
        }
        let fine = topology.fine();
        let coarse = topology.coarse();
        let supers = topology.supers();
        if fine.size() != layout.input_bytes()
            || coarse.size() != layout.published_bytes()
            || supers.size() != layout.published_bytes()
        {
            return Err("GPU hierarchy publication layout mismatch".into());
        }
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let alloc = |label, size, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage,
                mapped_at_creation: false,
            })
        };
        let mut buffers = BTreeMap::new();
        let mut copies = Vec::new();
        let v = u64::from(layout.vertices);
        let nn = u64::from(layout.neighbors);
        let storage = wgpu::BufferUsages::STORAGE
            | wgpu::BufferUsages::COPY_SRC
            | wgpu::BufferUsages::COPY_DST;
        for (name, source, offset, words) in [
            ("csr_row_ptr", fine, ROW, v + 1),
            ("csr_neighbors", fine, layout.neighbor_offset(), nn),
            ("cluster_id", coarse, layout.ids_offset(), v),
            ("cluster_inv_size", coarse, layout.inverse_size_offset(), v),
            ("coarse_row_ptr", coarse, ROW, v + 1),
            ("coarse_neighbors", coarse, layout.neighbor_offset(), nn),
            ("super_id", supers, layout.ids_offset(), v),
            ("super_inv_size", supers, layout.inverse_size_offset(), v),
            ("super_row_ptr", supers, ROW, v + 1),
            ("super_neighbors", supers, layout.neighbor_offset(), nn),
        ] {
            buffers.insert(name, alloc(name, words * 4, storage));
            copies.push(CopyRange {
                source: source.clone(),
                offset: offset * 4,
                name,
            });
        }
        for name in ["u_nedo", "sp"] {
            buffers.insert(name, alloc(name, 16, storage | wgpu::BufferUsages::UNIFORM));
        }
        let indirect = alloc(
            "GPU neural indirect schedule",
            INDIRECT_WORDS * 4,
            storage | wgpu::BufferUsages::INDIRECT,
        );
        let flags = Self::flags(pipelines);
        let fp16 = pipelines.tier.fp16();
        let params = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("GPU neural publication params"),
            contents: bytemuck::bytes_of(&[layout.vertices, limit, flags, u32::from(fp16)]),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("GPU neural publication"),
            source: wgpu::ShaderSource::Wgsl(
                include_str!("../../shaders/multigrid_publish.wgsl").into(),
            ),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("GPU neural publication"),
            layout: None,
            module: &module,
            entry_point: Some("publish"),
            compilation_options: Default::default(),
            cache: None,
        });
        let entries: Vec<_> = [
            &params,
            fine,
            coarse,
            supers,
            &buffers["u_nedo"],
            &buffers["sp"],
            &indirect,
        ]
        .into_iter()
        .enumerate()
        .map(|(i, b)| wgpu::BindGroupEntry {
            binding: i as u32,
            resource: b.as_entire_binding(),
        })
        .collect();
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("GPU neural publication"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &entries,
        });
        let make_copy = |entry: &str, source: &wgpu::Buffer, names: &[&str]| {
            let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: None,
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            });
            let mut entries = vec![
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: params.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: source.as_entire_binding(),
                },
            ];
            for (i, name) in names.iter().enumerate() {
                entries.push(wgpu::BindGroupEntry {
                    binding: 7 + i as u32,
                    resource: buffers[name].as_entire_binding(),
                });
            }
            let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(entry),
                layout: &pipeline.get_bind_group_layout(0),
                entries: &entries,
            });
            (pipeline, bind)
        };
        let conditional_copies = [
            make_copy("copy_fine", fine, &["csr_row_ptr", "csr_neighbors"]),
            make_copy(
                "copy_level",
                coarse,
                &[
                    "coarse_row_ptr",
                    "coarse_neighbors",
                    "cluster_id",
                    "cluster_inv_size",
                ],
            ),
            make_copy(
                "copy_level",
                supers,
                &[
                    "super_row_ptr",
                    "super_neighbors",
                    "super_id",
                    "super_inv_size",
                ],
            ),
        ];
        if let Some(e) = scope.pop().await {
            return Err(e.to_string());
        }
        Ok(Self {
            layout,
            flags,
            fp16,
            buffers,
            copies,
            conditional_copies,
            indirect,
            pipeline,
            bind,
        })
    }
    /// After topology commit, before any consumer of the published graphs.
    /// Source is the last successful transaction, not the scratch candidate.
    pub fn encode(&self, encoder: &mut wgpu::CommandEncoder) {
        for copy in &self.copies {
            let target = &self.buffers[copy.name];
            encoder.copy_buffer_to_buffer(&copy.source, copy.offset, target, 0, target.size());
        }
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.bind, &[]);
        pass.dispatch_workgroups(1, 1, 1);
    }
    /// Zero workgroups on quiet or failed transactions. Unlike unconditional
    /// buffer copies, this leaves all native streams untouched in those cases.
    pub(crate) fn encode_committed(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        control: &wgpu::Buffer,
        offset: u64,
    ) {
        let mut pass = encoder.begin_compute_pass(&Default::default());
        for (pipeline, bind) in &self.conditional_copies {
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, bind, &[]);
            pass.dispatch_workgroups_indirect(control, offset);
        }
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.bind, &[]);
        pass.dispatch_workgroups_indirect(control, offset);
    }

    pub fn lookup(&self, name: &str) -> Option<&wgpu::Buffer> {
        self.buffers.get(name)
    }
    pub fn indirect(&self) -> &wgpu::Buffer {
        &self.indirect
    }
    pub(crate) fn capacity_counts(
        &self,
        buffers: &SimulationBuffers,
        pipelines: &ComputePipelines,
    ) -> Result<GridCounts, String> {
        if self.flags != Self::flags(pipelines)
            || self.fp16 != pipelines.tier.fp16()
            || self.fp16 != buffers.fp16()
        {
            return Err("GPU publication precision or schedule mismatch".into());
        }
        let n = u64::from(self.layout.vertices);
        for (name, bytes) in [
            ("grad_u32", n * 16),
            ("raw_grad", n * 16),
            ("last_grad", n * 16),
            ("last_update", n * 16),
            ("update_out", n * 16),
            ("dir_buf", n * 16),
            ("h0_buf", n * 128),
            ("v_buf", n * 128),
            ("coarse_acc", n * 128),
            ("coarse_h", n * 128),
            ("coarse_out", n * 128),
            ("super_acc", n * 128),
            ("super_h", n * 128),
            ("super_out", n * 128),
            ("reduce_stats", n.div_ceil(64) * 16),
        ] {
            if buffers.lookup(name).is_none_or(|b| b.size() < bytes) {
                return Err(format!(
                    "GPU dynamic neural scratch capacity too small: {name}"
                ));
            }
        }
        Ok(GridCounts {
            vertices: self.layout.vertices,
            clusters: self.layout.vertices,
            supers: self.layout.vertices,
        })
    }
}
