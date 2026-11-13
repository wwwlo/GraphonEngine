//! `smaa_edge`/`smaa_weights`/`smaa_blend` — SMAA 1x (Subpixel Morphological
//! Anti-Aliasing, порт оригинального SMAA.h v2.8 — Jiménez et al., MIT).
//! Между dlaa_fuse и cas_sharpen: edge пишет luma-рёбра в rt.smaa_edges,
//! weights считает площади паттернов (area/search LUT) в rt.smaa_weights,
//! blend возвращает сглаженный кадр в rt.smaa_output (CAS читает его вместо
//! intermediate). smaa_threshold = 0 → пропуск (все три стадии).

use crate::stage::{fullscreen_draw, FrameContext, CLEAR_BLACK};

pub fn run_edge(ctx: &mut FrameContext) {
    if ctx.snapshot.post.smaa_threshold == 0.0 {
        ctx.note_skip("SMAA выключен (threshold = 0)");
        return;
    }
    ctx.note_pass("smaa edge");
    let stamp = ctx.gpu_stamp();
    fullscreen_draw(
        ctx.encoder,
        &ctx.resources,
        "smaa edge",
        &ctx.resources.smaa_edge_pipeline,
        ctx.resources.smaa_edge_group(),
        &ctx.resources.rt.smaa_edges,
        CLEAR_BLACK,
        stamp,
    );
}

pub fn run_weights(ctx: &mut FrameContext) {
    if ctx.snapshot.post.smaa_threshold == 0.0 {
        ctx.note_skip("SMAA выключен (threshold = 0)");
        return;
    }
    if ctx.resources.smaa_weights_group().is_none() {
        ctx.note_skip("SMAA: LUT не залиты (первый кадр)");
        return;
    }
    ctx.note_pass("smaa weights");
    let stamp = ctx.gpu_stamp();
    fullscreen_draw(
        ctx.encoder,
        &ctx.resources,
        "smaa weights",
        &ctx.resources.smaa_weights_pipeline,
        ctx.resources.smaa_weights_group().unwrap(),
        &ctx.resources.rt.smaa_weights,
        CLEAR_BLACK,
        stamp,
    );
}

pub fn run_blend(ctx: &mut FrameContext) {
    if ctx.snapshot.post.smaa_threshold == 0.0 {
        ctx.note_skip("SMAA выключен (threshold = 0)");
        return;
    }
    ctx.note_pass("smaa blend");
    let stamp = ctx.gpu_stamp();
    fullscreen_draw(
        ctx.encoder,
        &ctx.resources,
        "smaa blend",
        &ctx.resources.smaa_blend_pipeline,
        ctx.resources.smaa_blend_group(),
        &ctx.resources.rt.smaa_output,
        CLEAR_BLACK,
        stamp,
    );
}
