//! `lens_flares` — anamorphic + sun lens flares (Beautify, ¼-res аддитив).
//!
//! Источник — выход TAA по паритету; композит аддит ¼-текстуру до тонмапа.
//! Обе интенсивности нулевые → пропуск (текстура нулевая с создания).

use crate::stage::FrameContext;

pub fn run(ctx: &mut FrameContext) {
    if ctx.snapshot.post.flare_intensity <= 0.0 && ctx.snapshot.post.anamorphic_intensity <= 0.0 {
        return;
    }
    let parity = (ctx.frame_index % 2) as u32;
    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("lens flares"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &ctx.resources.rt.flares,
            resolve_target: None,
            ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
            depth_slice: None,
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(&ctx.resources.flares_pipeline);
    pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
    pass.set_bind_group(1, ctx.resources.flares_group(parity), &[]);
    pass.draw(0..3, 0..1);
}
