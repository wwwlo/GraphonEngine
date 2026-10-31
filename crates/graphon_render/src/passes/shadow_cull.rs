//! `shadow_cull` — отсев кастеров теней (38c): compute-компакция инстансов
//! с cast_shadows в per-(объём, меш) списки + instanceCount indirect-
//! аргументов shadow_cull-буфера. Объёмы — каскады CSM (с 38d ещё грани
//! точечных). Теневые пассы рисуют draw_indexed_indirect по этим спискам.

use crate::snapshot::MAX_INSTANCES;
use crate::stage::{FrameContext, CULL_WORKGROUP};

pub fn run(ctx: &mut FrameContext) {
    let instances = ctx.snapshot.instances.len().min(MAX_INSTANCES) as u32;

    if instances == 0 {
        ctx.note_skip("нет инстансов");
        return;
    }

    ctx.note_pass("shadow cull");
    let stamp = ctx.gpu_stamp_compute();
    let mut c = ctx
        .encoder
        .begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("shadow cull"),
            timestamp_writes: stamp,
        });
    c.set_pipeline(ctx.resources.shadow_cull_pipeline());
    c.set_bind_group(0, ctx.resources.shadow_cull_group(), &[]);
    c.dispatch_workgroups(instances.div_ceil(CULL_WORKGROUP), 1, 1);
}
