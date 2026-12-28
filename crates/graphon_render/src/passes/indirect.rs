//! `indirect_apply` — аддитивное вливание накопленного непрямого освещения
//! (фаза 5e, webray-style MC: ветка pathtrace.wgsl для mode ≠ PathTrace)
//! в LightBuffer. SSRTGI при активном indirect пропускается (анти-двойной
//! учёт) — см. passes/gi.rs; GRAPHON_INDIRECT=0 возвращает SSRTGI.

use crate::debug_view::DebugView;
use crate::stage::{fullscreen_draw, FrameContext};

pub fn run(ctx: &mut FrameContext) {
    if !ctx.snapshot.indirect_enabled || ctx.snapshot.debug_view == DebugView::PathTrace {
        ctx.note_skip("непрямое выключено или режим PathTrace");
        return;
    }

    // The rich lighting buffer consumes *last frame’s* path-traced indirect
    // result by design. A current-frame PT reset happens too late to protect
    // this composite. Exclude another world/source and a skipped/aborted frame.
    if !ctx
        .resources
        .indirect_frame_sky
        .is_some_and(|(frame, source)| {
            frame.checked_add(1) == Some(ctx.frame_index) && source == ctx.resources.sky_plan.source
        })
    {
        ctx.note_skip("indirect history: new sky or discontinuity");
        return;
    }
    let stamp = ctx.gpu_stamp("indirect apply");
    fullscreen_draw(
        ctx.encoder,
        &ctx.resources,
        "indirect apply",
        &ctx.resources.indirect_apply_pipeline,
        ctx.resources.indirect_apply_group(),
        &ctx.resources.rt.light_buffer,
        wgpu::LoadOp::Load,
        stamp,
    );
}
