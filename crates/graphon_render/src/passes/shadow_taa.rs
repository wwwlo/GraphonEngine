//! `shadow_taa` — мягкие тени Tiny Glade (фаза 5b), два прохода:
//!
//! 1. **Марч** (shadow_march.wgsl, экранное разрешение): блокер-поиск в
//!    атласе с дуэтом «линейный+point» сэмплеров и диском тапов радиуса
//!    полутени (радиус ∝ зазору приёмник-блокер — контактное затвердевание).
//! 2. **Накопление** (shadow_taa.wgsl): dedicated-аккумулятор теней
//!    (приём Unigine «свой временной накопитель у каждого SS-эффекта»):
//!    репроекция по prev_view_proj, кламп к min/max 3×3, длинная история.
//!    Лайт-пасс читает свежее поле билинейно — одна выборка вместо марча.

use crate::stage::FrameContext;

pub fn run(ctx: &mut FrameContext) {
    let has_sun = ctx.snapshot.sun.map(|s| s.intensity > 0.0).unwrap_or(false);
    if !has_sun {
        return;
    }
    let parity = (ctx.frame_index % 2) as u32;

    // 1. Сырой марч видимости.
    {
        let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("shadow march"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &ctx.resources.rt.shadow_vis,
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
        pass.set_pipeline(&ctx.resources.shadow_march_pipeline);
        pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
        pass.set_bind_group(1, ctx.resources.shadow_march_group(), &[]);
        pass.draw(0..3, 0..1);
    }

    // 2. Накопление: история prev → свежая история (пари чередует A/B).
    let out_view = if parity % 2 == 0 {
        &ctx.resources.rt.shadow_hist_a
    } else {
        &ctx.resources.rt.shadow_hist_b
    };
    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("shadow taa"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: out_view,
            resolve_target: None,
            ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::WHITE), store: wgpu::StoreOp::Store },
            depth_slice: None,
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(&ctx.resources.shadow_taa_pipeline);
    pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
    pass.set_bind_group(1, ctx.resources.shadow_taa_group(parity), &[]);
    pass.draw(0..3, 0..1);
}
