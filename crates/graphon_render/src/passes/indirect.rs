//! `indirect_apply` — аддитивное вливание накопленного непрямого освещения
//! (фаза 5e, webray-style MC: ветка pathtrace.wgsl для mode ≠ PathTrace)
//! в LightBuffer. SSRTGI при активном indirect пропускается (анти-двойной
//! учёт) — см. passes/gi.rs; GRAPHON_INDIRECT=0 возвращает SSRTGI.

use crate::debug_view::DebugView;
use crate::stage::FrameContext;

pub fn run(ctx: &mut FrameContext) {
    if !ctx.snapshot.indirect_enabled || ctx.snapshot.debug_view == DebugView::PathTrace {
        return;
    }

    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("indirect apply"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &ctx.resources.rt.light_buffer,
            resolve_target: None,
            ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
            depth_slice: None,
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(&ctx.resources.indirect_apply_pipeline);
    pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
    pass.set_bind_group(1, ctx.resources.indirect_apply_group(), &[]);
    pass.draw(0..3, 0..1);
}
