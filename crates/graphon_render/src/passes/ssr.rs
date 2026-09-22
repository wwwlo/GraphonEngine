//! `ssr` — screen-space отражения (фаза 3).
//!
//! Читает LightBuffer (сцена до тумана), мапчит отражённый луч по глубине
//! с бинарным рефайном, френель по f0/metal; пишет `reflect` = сцена +
//! отражения. Гейт по roughness (< 0.35), затухание к краям экрана.
//! Временной накопитель — фаза 3+ (урок Unigine: у каждого SS-эффекта свой).

use crate::stage::FrameContext;

pub fn run(ctx: &mut FrameContext) {
    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("ssr"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &ctx.resources.rt.reflect,
            resolve_target: None,
            ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
            depth_slice: None,
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });

    pass.set_pipeline(&ctx.resources.ssr_pipeline);
    pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
    pass.set_bind_group(1, ctx.resources.ssr_group(), &[]);
    pass.draw(0..3, 0..1);
}
