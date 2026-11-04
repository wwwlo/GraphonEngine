//! `ssr` — screen-space отражения (фаза 3) + BVH-фолбэк с компакцией
//! промахов (фаза 5c, Tiny Glade).
//!
//! 1. Фрагмент-пасс: мапч по глубине; попадания пишут отражение в
//!    `reflect`, промахи помечаются в маске R8.
//! 2. `cs_zero`/`cs_compact`: атомарная компакция промахов в список.
//! 3. `cs_fallback`: трасса промахов по прокси-BVH (тот же буфер, что у
//!    GI-фолбэка), результат — storage-записью в `reflect`. Тяжёлый
//!    трейсинг выполняют только потоки-промахи.

/// Workgroup компакции/фолбэка SSR (зеркалит @workgroup_size(64) в
/// shaders/ssr_fallback.wgsl). Численно совпадает со CULL_WORKGROUP
/// случайно — это тюнинг своего шейдера, общей константой не делать.
const SSR_COMPACT_WORKGROUP: u32 = 64;

use crate::stage::FrameContext;

pub fn run(ctx: &mut FrameContext) {
    ctx.note_pass("ssr");
    {
        let stamp = ctx.gpu_stamp();
        let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("ssr"),
            color_attachments: &[
                Some(wgpu::RenderPassColorAttachment {
                    view: &ctx.resources.rt.reflect,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                }),
                Some(wgpu::RenderPassColorAttachment {
                    view: &ctx.resources.rt.ssr_miss,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                }),
            ],
            depth_stencil_attachment: None,
            timestamp_writes: stamp,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&ctx.resources.ssr_pipeline);
        pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
        pass.set_bind_group(1, ctx.resources.ssr_group(), &[]);
        pass.draw(0..3, 0..1);
    }

    let pixels = ctx.target_size.0 * ctx.target_size.1;
    let workgroups = pixels.div_ceil(SSR_COMPACT_WORKGROUP);

    // Обнуление счётчика списка.
    ctx.note_pass("ssr zero");
    {
        let stamp = ctx.gpu_stamp_compute();
        let mut c = ctx
            .encoder
            .begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("ssr zero"),
                timestamp_writes: stamp,
            });
        c.set_pipeline(&ctx.resources.ssr_zero_pipeline);
        c.set_bind_group(0, ctx.resources.frame_group_compute(), &[]);
        c.set_bind_group(1, ctx.resources.ssr_fallback_group(), &[]);
        c.dispatch_workgroups(1, 1, 1);
    }

    // Компакция промахов.
    ctx.note_pass("ssr compact");
    {
        let stamp = ctx.gpu_stamp_compute();
        let mut c = ctx
            .encoder
            .begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("ssr compact"),
                timestamp_writes: stamp,
            });
        c.set_pipeline(&ctx.resources.ssr_compact_pipeline);
        c.set_bind_group(0, ctx.resources.frame_group_compute(), &[]);
        c.set_bind_group(1, ctx.resources.ssr_fallback_group(), &[]);
        c.dispatch_workgroups(workgroups, 1, 1);
    }

    // BVH-фолбэк только для промахов.
    ctx.note_pass("ssr fallback");
    let stamp = ctx.gpu_stamp_compute();
    let mut c = ctx
        .encoder
        .begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("ssr fallback"),
            timestamp_writes: stamp,
        });
    c.set_pipeline(&ctx.resources.ssr_fallback_pipeline);
    c.set_bind_group(0, ctx.resources.frame_group_compute(), &[]);
    c.set_bind_group(1, ctx.resources.ssr_fallback_group(), &[]);
    c.dispatch_workgroups(workgroups, 1, 1);
}
