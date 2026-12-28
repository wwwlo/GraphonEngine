//! `blit_to_swapchain` — вывод кадра.
//!
//! Натив (scale 1): passthrough-блит sharpened → вывод (CAS отработал во
//! внутреннем разрешении). Апскейл (фаза 5): FSR 1.0 — EASU растягивает
//! sharpened в upscaled полного размера, RCAS шарпит уже в разрешении
//! дисплея (канонический порядок FSR: шарпенинг после апскейла). SSAA
//! (scale > 1): fs_downsample ужимает sharpened в полный размер (bilinear
//! resolve), RCAS — как у FSR.

use crate::stage::{fullscreen_draw, FrameContext, CLEAR_BLACK};

/// The timer covers the existing presentation draw, not an additional fullscreen pass.
fn display_pass_label(ctx: &FrameContext, legacy: &'static str) -> &'static str {
    let settings = ctx.snapshot.post.sharpen_deblur;
    if ctx.snapshot.debug_view != crate::DebugView::Final || settings.uniform()[1] <= 0. {
        return legacy;
    }
    match settings.mode {
        crate::SharpenDeblurMode::Sharpen => "display sharpen",
        crate::SharpenDeblurMode::Deblur => "display deblur",
        _ => legacy,
    }
}

pub fn run(ctx: &mut FrameContext) {
    let Some(bypass_cas) = ctx.post_plan.bypass_cas else {
        // A custom schedule without a published current-frame composite has nothing to present.
        let _pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("no current display color"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: ctx.target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: CLEAR_BLACK,
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        return;
    };
    if (0.999..=1.001).contains(&ctx.render_scale)
        || ctx.snapshot.debug_view.transparency_producers().is_some()
    {
        let label = display_pass_label(ctx, "blit passthrough");
        let stamp = ctx.gpu_stamp(label);
        fullscreen_draw(
            ctx.encoder,
            &ctx.resources,
            label,
            &ctx.resources.blit_pipeline,
            ctx.resources.presentation_groups(bypass_cas).0,
            ctx.target,
            CLEAR_BLACK,
            stamp,
        );
        return;
    }

    if ctx.render_scale > 1.001 {
        // Brute-force SSAA: билинейный даунсэмпл в полный размер...
        {
            let stamp = ctx.gpu_stamp("ssaa downsample");
            fullscreen_draw(
                ctx.encoder,
                &ctx.resources,
                "ssaa downsample",
                &ctx.resources.downsample_pipeline,
                ctx.resources.presentation_groups(bypass_cas).1,
                &ctx.resources.rt.upscaled,
                CLEAR_BLACK,
                stamp,
            );
        }
    } else {
        // FSR: EASU в upscaled полного размера...
        {
            let stamp = ctx.gpu_stamp("fsr easu");
            fullscreen_draw(
                ctx.encoder,
                &ctx.resources,
                "fsr easu",
                &ctx.resources.easu_pipeline,
                ctx.resources.presentation_groups(bypass_cas).1,
                &ctx.resources.rt.upscaled,
                CLEAR_BLACK,
                stamp,
            );
        }
    }

    // ...затем RCAS в свопчейн.
    let label = display_pass_label(ctx, "fsr rcas");
    let stamp = ctx.gpu_stamp(label);
    fullscreen_draw(
        ctx.encoder,
        &ctx.resources,
        label,
        &ctx.resources.rcas_pipeline,
        ctx.resources.rcas_group(),
        ctx.target,
        CLEAR_BLACK,
        stamp,
    );
}
