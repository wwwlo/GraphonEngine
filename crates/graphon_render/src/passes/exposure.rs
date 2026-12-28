//! `exposure` — автоэкспозиция (Eye Adaptation, Beautify).
//!
//! Compute по HDR на позиции замера: средняя яркость → адаптация
//! состояния в exposure_buffer. Композит читает adapted, когда включена
//! автоэкспозиция (post.exposure.x > AUTO_EXPOSURE_THRESHOLD); выключенная
//! стадия пропускается.

use crate::snapshot::AUTO_EXPOSURE_THRESHOLD;
use crate::stage::FrameContext;

pub fn run(ctx: &mut FrameContext) {
    if ctx.snapshot.post.auto_exposure <= AUTO_EXPOSURE_THRESHOLD {
        ctx.note_skip("автоэкспозиция выключена");
        return;
    }
    let input = ctx
        .post_plan
        .input(crate::snapshot::PostEffect::Exposure)
        .binding(ctx.frame_index);
    let stamp = ctx.gpu_stamp_compute("eye adaptation");
    let mut pass = ctx
        .encoder
        .begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("eye adaptation"),
            timestamp_writes: stamp,
        });
    pass.set_pipeline(&ctx.resources.exposure_pipeline);
    pass.set_bind_group(0, ctx.resources.frame_group_compute(), &[]);
    pass.set_bind_group(1, ctx.resources.exposure_group(input), &[]);
    pass.dispatch_workgroups(1, 1, 1);
}
