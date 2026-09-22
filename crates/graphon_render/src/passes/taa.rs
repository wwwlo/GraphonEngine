//! `taa` — temporal AA после лайтинга, до поста (Flax).
//!
//! Джиттер проекции навешивается на CPU (stage.rs, Гальтон 2/3);
//! здесь — репроекция по prev_view_proj, клампинг истории по 3×3
//! окрестности, ping-pong history по паритету кадра.

use crate::stage::FrameContext;

pub fn run(ctx: &mut FrameContext) {
    let parity = (ctx.frame_index % 2) as u32;
    let out = ctx.resources.taa_out_view(parity);

    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("taa"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: out,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                store: wgpu::StoreOp::Store,
            },
            depth_slice: None,
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });

    pass.set_pipeline(&ctx.resources.taa_pipeline);
    pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
    pass.set_bind_group(1, ctx.resources.taa_group(parity), &[]);
    pass.draw(0..3, 0..1);
}
