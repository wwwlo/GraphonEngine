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

    ctx.note_pass("indirect apply");
    let stamp = ctx.gpu_stamp();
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
