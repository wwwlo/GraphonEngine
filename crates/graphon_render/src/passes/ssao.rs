//! `ssao` — полусферическое ambient-затенение по depth+нормалям (фаза 2а).
//! Пишет R8-текстуру, которую читает `deferred_light` (ambient-слагаемое) и
//! композит (debug view). Смягчение шум-паттерна берёт на себя TAA.

use crate::stage::FrameContext;

pub fn run(ctx: &mut FrameContext) {
    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("ssao"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &ctx.resources.rt.ssao,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::WHITE),
                store: wgpu::StoreOp::Store,
            },
            depth_slice: None,
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });

    pass.set_pipeline(&ctx.resources.ssao_pipeline);
    pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
    pass.set_bind_group(1, ctx.resources.ssao_group(), &[]);
    pass.draw(0..3, 0..1);
}
