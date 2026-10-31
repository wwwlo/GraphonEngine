//! `blit_to_swapchain` — вывод кадра.
//!
//! Натив (scale 1): passthrough-блит sharpened → вывод (CAS отработал во
//! внутреннем разрешении). Апскейл (фаза 5): FSR 1.0 — EASU растягивает
//! sharpened в upscaled полного размера, RCAS шарпит уже в разрешении
//! дисплея (канонический порядок FSR: шарпенинг после апскейла).

use crate::stage::{fullscreen_draw, FrameContext, CLEAR_BLACK};

pub fn run(ctx: &mut FrameContext) {
    if ctx.render_scale >= 0.999 {
        ctx.note_pass("blit passthrough");
        let stamp = ctx.gpu_stamp();
        fullscreen_draw(
            ctx.encoder,
            &ctx.resources,
            "blit passthrough",
            &ctx.resources.blit_pipeline,
            ctx.resources.blit_group(),
            ctx.target,
            CLEAR_BLACK,
            stamp,
        );
        return;
    }

    // FSR: EASU в upscaled полного размера...
    ctx.note_pass("fsr easu");
    {
        let stamp = ctx.gpu_stamp();
        fullscreen_draw(
            ctx.encoder,
            &ctx.resources,
            "fsr easu",
            &ctx.resources.easu_pipeline,
            ctx.resources.easu_group(),
            &ctx.resources.rt.upscaled,
            CLEAR_BLACK,
            stamp,
        );
    }

    // ...затем RCAS в свопчейн.
    ctx.note_pass("fsr rcas");
    let stamp = ctx.gpu_stamp();
    fullscreen_draw(
        ctx.encoder,
        &ctx.resources,
        "fsr rcas",
        &ctx.resources.rcas_pipeline,
        ctx.resources.rcas_group(),
        ctx.target,
        CLEAR_BLACK,
        stamp,
    );
}
