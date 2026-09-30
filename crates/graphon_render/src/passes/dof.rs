//! `dof` — Depth of Field v1 (Beautify «Blur»).
//!
//! Читает выход TAA (после shader_post) + главную глубину, пишет post_a и
//! возвращает блитом в выход TAA (паттерн readback цепочки SG4 — читать и
//! писать одну текстуру нельзя). max_coc = 0 → пропуск.

use crate::stage::FrameContext;

pub fn run(ctx: &mut FrameContext) {
    if ctx.snapshot.post.dof_max_coc <= 0.0 {
        return;
    }
    let parity = (ctx.frame_index % 2) as u32;
    {
        let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("dof"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &ctx.resources.rt.post_a,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&ctx.resources.dof_pipeline);
        pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
        pass.set_bind_group(1, ctx.resources.dof_group(parity), &[]);
        pass.draw(0..3, 0..1);
    }
    // Readback: post_a → выход TAA (штатный блит bgl_blit).
    let taa_out = ctx.resources.taa_out_view(parity);
    let mut blit = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("dof readback"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: taa_out,
            resolve_target: None,
            ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
            depth_slice: None,
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    blit.set_pipeline(&ctx.resources.post_blit_pipeline);
    blit.set_bind_group(0, ctx.resources.frame_group(), &[]);
    blit.set_bind_group(1, ctx.resources.post_blit_group(), &[]);
    blit.draw(0..3, 0..1);
}
