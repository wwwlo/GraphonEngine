//! `sky` — небо прямо в LightBuffer (emissive-семантика Flax).
//!
//! Фаза 1: процедурный градиент + солнечный диск; перекрытие проверяется
//! вручную по depth (textureLoad + discard), без depth-attachment.
//! Фаза 2: скайбокс-кубмапа, LUT-атмосфера (Unigine Common Pass / Bevy).

use crate::stage::FrameContext;

pub fn run(ctx: &mut FrameContext) {
    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("sky"),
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

    pass.set_pipeline(&ctx.resources.sky_pipeline);
    pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
    pass.set_bind_group(1, ctx.resources.sky_group(), &[]);
    pass.draw(0..3, 0..1);
}
