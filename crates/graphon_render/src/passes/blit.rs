//! `blit_to_swapchain` — вывод кадра.
//!
//! Натив (scale 1): passthrough-блит sharpened → вывод (CAS отработал во
//! внутреннем разрешении). Апскейл (фаза 5): FSR 1.0 — EASU растягивает
//! sharpened в upscaled полного размера, RCAS шарпит уже в разрешении
//! дисплея (канонический порядок FSR: шарпенинг после апскейла).

use crate::stage::FrameContext;

pub fn run(ctx: &mut FrameContext) {
    if ctx.render_scale >= 0.999 {
        let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("blit passthrough"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: ctx.target,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&ctx.resources.blit_pipeline);
        pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
        pass.set_bind_group(1, ctx.resources.blit_group(), &[]);
        pass.draw(0..3, 0..1);
        return;
    }

    // FSR: EASU в upscaled полного размера...
    {
        let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("fsr easu"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &ctx.resources.rt.upscaled,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&ctx.resources.easu_pipeline);
        pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
        pass.set_bind_group(1, ctx.resources.easu_group(), &[]);
        pass.draw(0..3, 0..1);
    }

    // ...затем RCAS в свопчейн.
    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("fsr rcas"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: ctx.target,
            resolve_target: None,
            ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
            depth_slice: None,
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(&ctx.resources.rcas_pipeline);
    pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
    pass.set_bind_group(1, ctx.resources.rcas_group(), &[]);
    pass.draw(0..3, 0..1);
}
