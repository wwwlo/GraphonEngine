//! `post_composite`, `cas_sharpen` — пост-обработка.
//!
//! Композит (урок Flax): exposure + ACES-fit тонмаппинг + виньетка одним
//! фуллскрин-блитом в промежуточный sRGB-таргет; он же выводит debug views.
//! CAS — фаза 3.

use crate::stage::FrameContext;

/// Один композитный пасс: exposure + ACES + виньетка + пульс аномалий
/// (Material Mask) / debug views. Источник HDR — выход TAA текущего паритета.
pub fn run_composite(ctx: &mut FrameContext) {
    let parity = (ctx.frame_index % 2) as u32;
    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("post composite"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &ctx.resources.rt.intermediate,
            resolve_target: None,
            ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
            depth_slice: None,
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });

    pass.set_pipeline(&ctx.resources.composite_pipeline);
    pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
    pass.set_bind_group(1, ctx.resources.composite_group(parity), &[]);
    pass.draw(0..3, 0..1);
}

/// Contrast Adaptive Sharpening (AMD CAS, Flax): intermediate → sharpened.
/// При выключенном CAS strength=0 в uniform — passthrough.
pub fn run_cas(ctx: &mut FrameContext) {
    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("cas sharpen"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &ctx.resources.rt.sharpened,
            resolve_target: None,
            ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
            depth_slice: None,
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });

    pass.set_pipeline(&ctx.resources.cas_pipeline);
    pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
    pass.set_bind_group(1, ctx.resources.cas_group(), &[]);
    pass.draw(0..3, 0..1);
}
