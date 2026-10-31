//! `gpu_cull` — фрустум-куллинг и компакция инстансов (фаза 5).
//!
//! Один compute-диспетч (ceil(N/64)) работает по инстансу: пишет видимые
//! инстансы в per-mesh списки и instanceCount indirect-аргументов. Счётчики
//! обнуляет CPU — заголовок и аргументы буфера перезаписываются каждый кадр
//! (см. stage.rs). Тени рисуют полный набор (identity = instance_index),
//! поэтому куллинг не влияет на casters вне фрустума.

use crate::snapshot::MAX_INSTANCES;
use crate::stage::{FrameContext, CULL_WORKGROUP};

pub fn run(ctx: &mut FrameContext) {
    let instances = ctx.snapshot.instances.len().min(MAX_INSTANCES) as u32;

    if instances == 0 {
        ctx.note_skip("нет инстансов");
        return;
    }

    ctx.note_pass("cull frustum");
    let stamp = ctx.gpu_stamp_compute();
    let mut c = ctx
        .encoder
        .begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("cull frustum"),
            timestamp_writes: stamp,
        });
    c.set_pipeline(&ctx.resources.cull_pipeline);
    c.set_bind_group(0, ctx.resources.frame_group_compute(), &[]);
    c.set_bind_group(1, ctx.resources.cull_group(), &[]);
    c.dispatch_workgroups(instances.div_ceil(CULL_WORKGROUP), 1, 1);
}
