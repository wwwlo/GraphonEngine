//! `path_trace` — прогрессивный path-трассировщик (фаза 5d, стиль webray).
//!
//! Один compute-диспетч 8×8: по 1 сэмплу на пиксель за кадр, накопление в
//! pt_accum, HDR-среднее — в pt_display (читает композит, mode 14). Запускается
//! только в режиме DebugView::PathTrace — вход в режим и движение камеры дают
//! reset (shadows.z), при неподвижной камере кадр дозирается.

use crate::debug_view::DebugView;
use crate::resources::PT_WORKGROUP;
use crate::stage::FrameContext;

pub fn run(ctx: &mut FrameContext) {
    if ctx.snapshot.debug_view != DebugView::PathTrace {
        return;
    }

    let mut c = ctx.encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
        label: Some("pathtrace"),
        timestamp_writes: None,
    });
    c.set_pipeline(&ctx.resources.pt_pipeline);
    c.set_bind_group(0, ctx.resources.frame_group_compute(), &[]);
    c.set_bind_group(1, ctx.resources.pt_group(), &[]);
    let (w, h) = ctx.target_size;
    c.dispatch_workgroups(w.div_ceil(PT_WORKGROUP), h.div_ceil(PT_WORKGROUP), 1);
}
