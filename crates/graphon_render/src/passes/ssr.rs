//! `ssr` — screen-space отражения (фаза 3) + BVH-фолбэк с компакцией
//! промахов (фаза 5c, Tiny Glade).
//!
//! 1. Фрагмент-пасс: мапч по глубине; попадания пишут отражение в
//!    `reflect`, промахи помечаются в маске R8.
//! 2. `cs_zero`/`cs_compact`: атомарная компакция промахов в список.
//! 3. `cs_fallback`: трасса промахов по прокси-BVH (тот же буфер, что у
//!    GI-фолбэка), результат — storage-записью в `reflect`. Тяжёлый
//!    трейсинг выполняют только потоки-промахи.

/// Workgroup компакции/фолбэка SSR (зеркалит @workgroup_size(8, 8) в
/// shaders/ssr_fallback.wgsl). 2D-сетка: плоский dispatch pixels/64
/// упирался в лимит 65535 групп на измерение при render scale > 1
/// (~2048²+ уже переполняло). Общей константой с CULL_WORKGROUP не делать.
const SSR_FLAT_WG: u32 = 8;

use crate::stage::FrameContext;

pub fn run(ctx: &mut FrameContext) {
    if ctx.snapshot.ssr_enabled {
        crate::resources::ContactShadows::build_ssr_bounds(ctx);
    }
    {
        let stamp = ctx.gpu_stamp("ssr");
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

    // Passthrough уже записал scene в reflect; при выключенном SSR список
    // промахов пуст, поэтому zero/compact/fallback — мёртвая работа.
    if !ctx.snapshot.ssr_enabled {
        return;
    }

    let (tw, th) = ctx.target_size;
    let (gw, gh) = (tw.div_ceil(SSR_FLAT_WG), th.div_ceil(SSR_FLAT_WG));

    // Обнуление счётчика списка.
    {
        let stamp = ctx.gpu_stamp_compute("ssr zero");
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
    {
        let stamp = ctx.gpu_stamp_compute("ssr compact");
        let mut c = ctx
            .encoder
            .begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("ssr compact"),
                timestamp_writes: stamp,
            });
        c.set_pipeline(&ctx.resources.ssr_compact_pipeline);
        c.set_bind_group(0, ctx.resources.frame_group_compute(), &[]);
        c.set_bind_group(1, ctx.resources.ssr_fallback_group(), &[]);
        c.dispatch_workgroups(gw, gh, 1);
    }

    // BVH-фолбэк только для промахов.
    let stamp = ctx.gpu_stamp_compute("ssr fallback");
    let mut c = ctx
        .encoder
        .begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("ssr fallback"),
            timestamp_writes: stamp,
        });
    c.set_pipeline(
        ctx.resources
            .ssr_fallback_pipeline
            .get(ctx.snapshot.ray_backend.uses_triangles()),
    );
    if let Some(native) = &ctx.resources.native_rt {
        c.set_bind_group(2, &native.group, &[]);
    }
    c.set_bind_group(0, ctx.resources.frame_group_compute(), &[]);
    c.set_bind_group(1, ctx.resources.ssr_fallback_group(), &[]);
    c.dispatch_workgroups(gw, gh, 1);
}
