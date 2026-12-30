//! Private mirror-camera visibility. Source membership is structural (not main-camera Hi-Z).
//! Each draw keeps its original index range and stable member order; coordinates in the compact
//! stream are selected by dynamic storage offsets, not optional INDIRECT_FIRST_INSTANCE.
use super::{FrameContext, FrameUploads};
use crate::{
    mesh::MeshId,
    resources::{FrameResources, GraphDraw, INSTANCE_RECORD_SIZE},
    snapshot::{MAX_PLANAR_CAPTURES, RenderSnapshot},
};
use graphon_runtime_config::Key;
use std::collections::HashSet;
use wgpu::*;

type Jobs = Vec<[u32; 8]>;
const ARG_BYTES: u64 = 20;
const LOCAL: u32 = 64;

struct Plan {
    jobs: Jobs,
    chunks: u32,
    end: u64,
    graph_start: usize,
    glass_start: usize,
}
impl Plan {
    fn new() -> Self {
        Self {
            jobs: Vec::new(),
            chunks: 0,
            end: 0,
            graph_start: 0,
            glass_start: 0,
        }
    }
    fn push(
        &mut self,
        source: u32,
        n: u32,
        first: u32,
        indices: u32,
        flags: u32,
        alignment: u64,
    ) -> Option<()> {
        let start = self.end.next_multiple_of(alignment);
        let chunks = n.div_ceil(LOCAL);
        self.jobs.push([
            source,
            n,
            (u32::try_from(start).ok()?) / 4,
            first,
            indices,
            flags,
            self.chunks,
            chunks,
        ]);
        self.end = start.checked_add(4 * u64::from(n))?;
        self.chunks = self.chunks.checked_add(chunks)?;
        Some(())
    }
}
fn stock_range(r: &FrameResources, s: &RenderSnapshot, mesh: MeshId) -> (u32, u32) {
    if let Some(t) = r
        .tess_state(mesh)
        .filter(|_| r.mesh(mesh).skin_buffer.is_none())
    {
        (0, (t.tris * 3 * t.effective_n2).min(u32::MAX as u64) as u32)
    } else {
        r.deformable_gpu
            .draw_range(mesh, None)
            .or_else(|| s.meshes.asset(mesh).lod_absolute_range(0))
            .unwrap_or_default()
    }
}
fn bound_mesh(r: &FrameResources, mesh: MeshId) -> bool {
    r.mesh(mesh).skin_buffer.is_none()
        && r.tess_state(mesh).is_none()
        && !r.deformable_gpu.is_registered(mesh)
}
fn plan(
    r: &FrameResources,
    s: &RenderSnapshot,
    slot: usize,
    align: u64,
    safe: &HashSet<(u64, u64)>,
) -> Option<Plan> {
    let mut p = Plan::new();
    if let Some(base) = &r.probe_base {
        for (mesh, _, also, ids) in &base.draws {
            if *also {
                continue;
            }
            let (first, indices) = stock_range(r, s, *mesh);
            p.push(
                ids.start,
                ids.end - ids.start,
                first,
                indices,
                1 | ((bound_mesh(r, *mesh) as u32) << 1),
                align,
            )?;
        }
    }
    p.graph_start = p.jobs.len();
    let graph_job = |p: &mut Plan, g: &GraphDraw| {
        let static_vertex = g.pbr_cull().is_some()
            || r.surface_variants
                .get(g.variant)
                .is_some_and(|v| safe.contains(&(v.uid, v.static_key)));
        let allowed = static_vertex && bound_mesh(r, MeshId(g.mesh));
        p.push(
            g.byte_offset / 4,
            g.count,
            g.first_index,
            g.index_count,
            (allowed as u32) << 1,
            align,
        )
    };
    for g in r.graph_draws().iter().chain(r.forward_graph_draws()) {
        graph_job(&mut p, g)?;
    }
    p.glass_start = p.jobs.len();
    let glass = if slot == 0 {
        r.planar_glass_draws()
    } else {
        &r.planar_slot_glass[slot]
    };
    for g in glass {
        graph_job(&mut p, g)?;
    }
    (!p.jobs.is_empty() && p.chunks > 0).then_some(p)
}

struct Kernels {
    layout: BindGroupLayout,
    classify: ComputePipeline,
    prefix: ComputePipeline,
    compact: ComputePipeline,
}
impl Kernels {
    fn new(d: &Device) -> Self {
        let entries: Vec<_> = (0..8u32)
            .map(|binding| BindGroupLayoutEntry {
                binding,
                visibility: ShaderStages::COMPUTE,
                ty: BindingType::Buffer {
                    ty: if binding == 0 {
                        BufferBindingType::Uniform
                    } else {
                        BufferBindingType::Storage {
                            read_only: binding < 5,
                        }
                    },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            })
            .collect();
        let layout = d.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("planar visibility"),
            entries: &entries,
        });
        let pl = d.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("planar visibility"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let shader = d.create_shader_module(ShaderModuleDescriptor {
            label: Some("planar cull"),
            source: ShaderSource::Wgsl(
                concat!(
                    include_str!("../../../../shaders/objects.wgsl"),
                    "\n",
                    include_str!("../../../../shaders/planar_cull.wgsl")
                )
                .into(),
            ),
        });
        let make = |e| {
            d.create_compute_pipeline(&ComputePipelineDescriptor {
                label: Some(e),
                layout: Some(&pl),
                module: &shader,
                entry_point: Some(e),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        Self {
            layout,
            classify: make("classify"),
            prefix: make("prefix"),
            compact: make("compact"),
        }
    }
}

pub(crate) struct Slot {
    /// Indirect ABI: [indexCount, instanceCount, firstIndex, baseVertex, 0].
    pub(crate) indirect: Buffer,
    pub(crate) jobs: Jobs,
    pub(crate) glass: BindGroup,
    pub(crate) graph_start: usize,
    pub(crate) glass_start: usize,
    table: Buffer,
    compute: BindGroup,
    glass_source: BindGroup,
    header: [u32; 4],
}
impl Slot {
    pub(crate) fn offset(&self, i: usize) -> u32 {
        self.jobs[i][2] * 4
    }
    pub(crate) fn draw(&self, pass: &mut RenderPass<'_>, i: usize) {
        pass.draw_indexed_indirect(&self.indirect, i as u64 * ARG_BYTES);
    }
}
pub(crate) struct MirrorCull {
    kernels: Kernels,
    ids: Buffer,
    masks: Buffer,
    sg_source: BindGroup,
    sources: [Buffer; 4],
    pub(crate) stock: BindGroup,
    pub(crate) sg: BindGroup,
    pub(crate) slots: [Option<Slot>; MAX_PLANAR_CAPTURES],
}
fn buffer(d: &Device, label: &str, size: u64, usage: BufferUsages) -> Buffer {
    d.create_buffer(&BufferDescriptor {
        label: Some(label),
        size,
        usage,
        mapped_at_creation: false,
    })
}
impl MirrorCull {
    /// Nominal bytes in private buffers. Shared sources, pipeline and bind groups are not counted twice.
    pub(crate) fn allocated_bytes(&self) -> u64 {
        self.ids.size()
            + self.masks.size()
            + self
                .slots
                .iter()
                .flatten()
                .map(|s| s.table.size() + s.indirect.size())
                .sum::<u64>()
    }
    pub(crate) fn slot(&self, index: usize) -> Option<(&Self, &Slot)> {
        self.slots.get(index)?.as_ref().map(|s| (self, s))
    }
    fn new(
        d: &Device,
        r: &FrameResources,
        ids_size: u64,
        mask_size: u64,
        sources: [Buffer; 4],
        old: Option<Self>,
    ) -> Self {
        let kernels = old.map(|o| o.kernels).unwrap_or_else(|| Kernels::new(d));
        let ids = buffer(d, "planar compact IDs", ids_size, BufferUsages::STORAGE);
        let masks = buffer(
            d,
            "planar visibility masks",
            mask_size,
            BufferUsages::STORAGE,
        );
        let stock = FrameResources::build_geometry_group(
            d,
            &r.bgl_geometry,
            &r.instances_buffer,
            &ids,
            &r.skin_palette_buffer,
            &r.prev_skin_palette_buffer,
        );
        let sg = FrameResources::build_geometry_sg_group(
            d,
            &r.bgl_geometry_sg,
            &r.gi_proxy_buffer,
            &r.instances_buffer,
            &ids,
            &r.skin_palette_buffer,
            &r.prev_skin_palette_buffer,
            &r.graph_params_buffer,
            &r.shadow_atlas_view,
            &r.linear_sampler,
            &r.sg_surface_params_buffer,
            &r.sg_material_params_buffer,
            &r.sg_env_view,
            &r.planar_zero_params_buffer,
            &r.planar_white_array,
            &r.sg_preset_samplers,
            &r.point_shadow_atlas_view,
            &r.probe_meta_buffer,
            &r.probe_sh_buffer,
            &r.probe_cube_view,
            &r.probe_params_buffer,
        );
        Self {
            kernels,
            ids,
            masks,
            stock,
            sg,
            sg_source: r.planar_geometry_sg_group.clone(),
            sources,
            slots: Default::default(),
        }
    }
    fn sync_slot(
        &mut self,
        d: &Device,
        r: &FrameResources,
        slot: usize,
        plan: Plan,
        cpu_count: u32,
        eligibility: u32,
        uploads: &mut FrameUploads,
    ) {
        let t = r.planar_target(slot);
        let table_bytes = 16 + plan.jobs.len() as u64 * 32;
        let arg_bytes = plan.jobs.len() as u64 * ARG_BYTES;
        if self.slots[slot]
            .as_ref()
            .is_none_or(|s| s.table.size() < table_bytes || s.glass_source != *t.glass_group)
        {
            let table = buffer(
                d,
                "planar cull draw ranges",
                table_bytes,
                BufferUsages::STORAGE | BufferUsages::COPY_DST,
            );
            let indirect = buffer(
                d,
                "planar cull indirect",
                arg_bytes,
                BufferUsages::STORAGE | BufferUsages::INDIRECT | BufferUsages::COPY_SRC,
            );
            let bindings = [
                &self.sources[0],
                &self.sources[1],
                &self.sources[2],
                &self.sources[3],
                &table,
                &self.masks,
                &self.ids,
                &indirect,
            ];
            let entries: Vec<_> = bindings
                .iter()
                .enumerate()
                .map(|(i, b)| BindGroupEntry {
                    binding: i as u32,
                    resource: b.as_entire_binding(),
                })
                .collect();
            let compute = d.create_bind_group(&BindGroupDescriptor {
                label: Some("mirror visibility group"),
                layout: &self.kernels.layout,
                entries: &entries,
            });
            let glass = FrameResources::build_planar_glass_group(
                d,
                &r.bgl_glass,
                &r.instances_buffer,
                &self.ids,
                t.scene_view,
                t.depth,
                &r.linear_sampler,
                &r.planar_zero_params_buffer,
                &r.planar_white_array,
                r.sky_env_binding(),
            );
            self.slots[slot] = Some(Slot {
                table,
                compute,
                indirect,
                glass,
                glass_source: t.glass_group.clone(),
                graph_start: 0,
                glass_start: 0,
                jobs: vec![],
                header: [0; 4],
            });
        }
        let s = self.slots[slot].as_mut().unwrap();
        let header = [plan.jobs.len() as u32, cpu_count, eligibility, plan.chunks];
        if s.header != header {
            uploads.write_buffer(&s.table, 0, super::cluster_bytes(&header));
            s.header = header;
        }
        if s.jobs != plan.jobs {
            uploads.write_buffer(&s.table, 16, super::cluster_bytes(plan.jobs.as_flattened()));
            s.jobs = plan.jobs;
        }
        s.graph_start = plan.graph_start;
        s.glass_start = plan.glass_start;
    }
}

pub(super) fn prepare(
    r: &mut FrameResources,
    d: &Device,
    uploads: &mut FrameUploads,
    s: &RenderSnapshot,
    eligibility: u64,
    cpu_count: usize,
    safe: &HashSet<(u64, u64)>,
) {
    if !Key::PlanarGpuCull.enabled() || r.planar_resident_sizes.iter().all(Option::is_none) {
        r.planar_cull = None;
        return;
    }
    // Never hold views of a released plane while another plane remains active.
    if r.planar_cull
        .as_ref()
        .is_some_and(|g| g.sg_source != r.planar_geometry_sg_group)
    {
        r.planar_cull = None;
    }
    let mut previous = r.planar_cull.take();
    if let Some(gpu) = &mut previous {
        for (slot, active) in r.planar_resident_sizes.iter().enumerate() {
            if active.is_none()
                || gpu.slots[slot]
                    .as_ref()
                    .is_some_and(|s| s.glass_source != *r.planar_target(slot).glass_group)
            {
                gpu.slots[slot] = None;
            }
        }
    }
    r.planar_cull = previous;
    if r.planar_frame_sizes.iter().all(Option::is_none) {
        return;
    }
    let limits = d.limits();
    let max = limits.max_storage_buffer_binding_size as u64;
    let align = u64::from(limits.min_storage_buffer_offset_alignment.max(4));
    let plans: [Option<Plan>; MAX_PLANAR_CAPTURES] =
        std::array::from_fn(|i| r.planar_frame_sizes[i].and_then(|_| plan(r, s, i, align, safe)));
    let sources = [
        r.planar_frame_buffer.clone(),
        r.instances_buffer.clone(),
        r.cull_buffer.clone(),
        r.probe_base
            .as_ref()
            .map(|b| &b.ids)
            .unwrap_or(&r.cull_buffer)
            .clone(),
    ];
    let window = r.instances_buffer.size() / INSTANCE_RECORD_SIZE * 4;
    let ids_size = plans
        .iter()
        .flatten()
        .map(|p| p.end + window)
        .max()
        .unwrap_or(0);
    let chunks = plans.iter().flatten().map(|p| p.chunks).max().unwrap_or(0);
    let jobs = plans
        .iter()
        .flatten()
        .map(|p| p.jobs.len() as u64)
        .max()
        .unwrap_or(0);
    let mask_size = u64::from(chunks) * 16;
    // Keep the exact P1 direct draw for empty or oversized workloads and restrictive devices.
    if ids_size == 0
        || ids_size > max
        || mask_size > max
        || jobs * 32 + 16 > max
        || sources[1..].iter().any(|b| b.size() > max)
        || chunks > limits.max_compute_workgroups_per_dimension
        || limits.max_storage_buffers_per_shader_stage < 7
        || eligibility > u32::MAX as u64
        || cpu_count > u32::MAX as usize
    {
        r.planar_cull = None;
        return;
    }
    let mut old = r.planar_cull.take();
    let mut gpu = if old.as_ref().is_some_and(|g| {
        g.ids.size() >= ids_size
            && g.masks.size() >= mask_size
            && g.sources == sources
            && g.sg_source == r.planar_geometry_sg_group
    }) {
        old.take().unwrap()
    } else {
        MirrorCull::new(d, r, ids_size, mask_size, sources, old)
    };
    for (i, p) in plans.into_iter().enumerate() {
        if let Some(p) = p {
            gpu.sync_slot(d, r, i, p, cpu_count as u32, eligibility as u32, uploads);
        } else {
            gpu.slots[i] = None;
        }
    }
    r.planar_cull = Some(gpu);
}

pub(crate) fn dispatch(ctx: &mut FrameContext, slot: usize) {
    let Some((gpu, s)) = ctx
        .resources
        .planar_cull
        .as_ref()
        .and_then(|g| g.slot(slot))
    else {
        return;
    };
    let stamp = ctx.gpu_stamp_compute(format!("planar cull {slot}"));
    let mut pass = ctx.encoder.begin_compute_pass(&ComputePassDescriptor {
        label: Some("planar visibility"),
        timestamp_writes: stamp,
    });
    pass.set_bind_group(0, &s.compute, &[]);
    pass.set_pipeline(&gpu.kernels.classify);
    pass.dispatch_workgroups(s.header[3], 1, 1);
    pass.set_pipeline(&gpu.kernels.prefix);
    pass.dispatch_workgroups(s.header[0].div_ceil(64), 1, 1);
    pass.set_pipeline(&gpu.kernels.compact);
    pass.dispatch_workgroups(s.header[3], 1, 1);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn planar_cull_ranges_preserve_binding_alignment_across_waves() {
        let mut p = Plan::new();
        for (src, n) in [(7, 65), (120, 0), (3, 129), (340, 1)] {
            p.push(src, n, 13, 39, 2, 256).unwrap();
        }
        assert_eq!(p.chunks, 6);
        assert_eq!(
            p.jobs.iter().map(|j| j[6]).collect::<Vec<_>>(),
            [0, 2, 2, 5]
        );
        assert_eq!(
            p.jobs.iter().map(|j| j[2] * 4).collect::<Vec<_>>(),
            [0, 512, 512, 1280]
        );
        for chunk in 0..p.chunks {
            let job = &p.jobs[p.jobs.partition_point(|j| j[6] <= chunk) - 1];
            assert!(chunk < job[6] + job[7]);
            assert_eq!(job[3..5], [13, 39]);
        }
    }

    #[test]
    fn planar_cull_rejects_non_addressable_dynamic_offsets() {
        let mut p = Plan::new();
        p.end = u64::from(u32::MAX) - 1;
        assert!(p.push(0, 20, 0, 36, 0, 256).is_none());
    }
}
