//! `gpu_cull` — фрустум-куллинг и компакция инстансов (фаза 5).
//!
//! Два compute-диспетча в отдельных пассах (барьер между пассами гарантирован):
//! `cs_zero` обнуляет счётчики и instanceCount, `cs_cull` пишет видимые
//! инстансы в per-mesh списки и instanceCount indirect-аргументов. Тени
//! рисуют полный набор (identity = instance_index), поэтому куллинг не
//! влияет на casters вне фрустума.

use crate::stage::{CULL_WORKGROUP, FrameContext};
use crate::snapshot::MAX_INSTANCES;

pub fn run(ctx: &mut FrameContext) {
    let instances = ctx.snapshot.instances.len().min(MAX_INSTANCES) as u32;

    {
        let mut c = ctx.encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("cull zero"),
            timestamp_writes: None,
        });
        c.set_pipeline(&ctx.resources.cull_zero_pipeline);
        c.set_bind_group(0, ctx.resources.frame_group_compute(), &[]);
        c.set_bind_group(1, ctx.resources.cull_group(), &[]);
        c.dispatch_workgroups(1, 1, 1);
    }

    if instances == 0 {
        return;
    }

    let mut c = ctx.encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
        label: Some("cull frustum"),
        timestamp_writes: None,
    });
    c.set_pipeline(&ctx.resources.cull_pipeline);
    c.set_bind_group(0, ctx.resources.frame_group_compute(), &[]);
    c.set_bind_group(1, ctx.resources.cull_group(), &[]);
    c.dispatch_workgroups(instances.div_ceil(CULL_WORKGROUP), 1, 1);
}
