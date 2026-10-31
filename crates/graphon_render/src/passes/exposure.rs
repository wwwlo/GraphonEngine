//! `exposure` — автоэкспозиция (Eye Adaptation, Beautify).
//!
//! Compute по выходу TAA (по паритету): средняя яркость → адаптация
//! состояния в exposure_buffer. Композит читает adapted, когда включена
//! автоэкспозиция (post.exposure.x > 0.5); выключенная стадия пропускается.

use crate::stage::FrameContext;

pub fn run(ctx: &mut FrameContext) {
    if ctx.snapshot.post.auto_exposure <= 0.5 {
        ctx.note_skip("автоэкспозиция выключена");
        return;
    }
    let parity = (ctx.frame_index % 2) as u32;
    ctx.note_pass("eye adaptation");
    let stamp = ctx.gpu_stamp_compute();
    let mut pass = ctx
        .encoder
        .begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("eye adaptation"),
            timestamp_writes: stamp,
        });
    pass.set_pipeline(&ctx.resources.exposure_pipeline);
    pass.set_bind_group(0, ctx.resources.frame_group_compute(), &[]);
    pass.set_bind_group(1, ctx.resources.exposure_group(parity), &[]);
    pass.dispatch_workgroups(1, 1, 1);
}
