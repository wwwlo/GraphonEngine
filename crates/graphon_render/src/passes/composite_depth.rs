//! Fullscreen CompositeDepth resolve from independent opaque and transparent
//! depth textures. Does not draw transparent geometry or mutate opaque depth.
use crate::debug_view::DebugView;
use crate::stage::FrameContext;

pub fn run(ctx: &mut FrameContext) {
    if ctx.snapshot.debug_view == DebugView::PathTrace {
        ctx.note_skip("PathTrace — composite depth not needed");
        return;
    }
    let stamp = ctx.gpu_stamp("composite depth");
    let rt = &ctx.resources.rt;
    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("composite depth min resolve"),
        color_attachments: &[],
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: &rt.depth_merged,
            depth_ops: Some(wgpu::Operations {
                load: wgpu::LoadOp::Clear(1.0),
                store: wgpu::StoreOp::Store,
            }),
            stencil_ops: None,
        }),
        timestamp_writes: stamp,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(&rt.composite_depth_pipeline);
    pass.set_bind_group(0, &rt.composite_depth_group, &[]);
    pass.draw(0..3, 0..1);
    drop(pass);
    ctx.note_pass("opaque+transparent depth resolve");
}

/// Only cutout/depth-writing particles change TransparentDepth after the
/// early composite. Re-resolve once immediately after their color pass.
pub fn run_late(ctx: &mut FrameContext) {
    if !ctx.snapshot.particles_enabled
        || !ctx
            .snapshot
            .particles
            .draws
            .iter()
            .any(|draw| draw.visible && draw.count > 0 && draw.depth_write)
    {
        ctx.note_skip("нет частиц, изменяющих TransparentDepth");
        return;
    }
    run(ctx);
}
