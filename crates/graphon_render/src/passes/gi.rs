//! `gi_trace`, `gi_apply` — SSRTGI «полный картофель» (Tiny Glade, фаза 3).
//!
//! Трассировка в ¼ разрешении: 1 косинус-луч на тексель, мапч по глубине
//! (пересечение по смене знака), попадание — радианс сцены с SSR, промах —
//! процедурное небо. Направление вращается по кадру — шум дожимает TAA.
//! Применение: косинус-боссинг (irradiance × albedo × k) в gi_applied,
//! вход тумана. BVH-фолбэк промахов и глубинная фильтрация апсемпла —
//! фаза 4 (сейчас это честно зафиксировано в спеке).

use crate::stage::FrameContext;

// Webray-непрямое освещение (фаза 5e) живёт в отдельной ветке
// pathtrace.wgsl + стадии indirect_apply; подавление двойного учёта SSRTGI —
// через extract() (gi_enabled && !indirect_enabled → frame.post.z = 0),
// сами стадии gi_trace/gi_apply всегда идут: gi_apply — ещё и проход
// сцены в gi_applied (вход тумана), его пропуск ломает цепочку.

pub fn run_trace(ctx: &mut FrameContext) {
    let rt = &ctx.resources.rt;
    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("gi trace"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &rt.gi,
            resolve_target: None,
            ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
            depth_slice: None,
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });

    pass.set_pipeline(&ctx.resources.gi_trace_pipeline);
    pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
    pass.set_bind_group(1, ctx.resources.gi_trace_group(), &[]);
    pass.draw(0..3, 0..1);
}

pub fn run_apply(ctx: &mut FrameContext) {
    let rt = &ctx.resources.rt;
    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("gi apply"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &rt.gi_applied,
            resolve_target: None,
            ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
            depth_slice: None,
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });

    pass.set_pipeline(&ctx.resources.gi_apply_pipeline);
    pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
    pass.set_bind_group(1, ctx.resources.gi_apply_group(), &[]);
    pass.draw(0..3, 0..1);
}
