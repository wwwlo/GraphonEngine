//! `dlaa_edge`/`dlaa_fuse` — DLAA (Directionally Localized AA, порт GShade
//! DLAA.fx — Andreev/BlueSkyDefender, CC BY 3.0). Между post_composite и
//! cas_sharpen: edge копирует композит в rt.dlaa (RGB = гамма-цвет,
//! A = сила края), fuse возвращает сглаженный результат в intermediate.
//! strength = 0 → пропуск (обе стадии).

use crate::stage::{fullscreen_draw, FrameContext, CLEAR_BLACK};

pub fn run_edge(ctx: &mut FrameContext) {
    if ctx.snapshot.post.dlaa_strength == 0.0 {
        ctx.note_skip("DLAA выключен (strength = 0)");
        return;
    }
    ctx.note_pass("dlaa edge");
    let stamp = ctx.gpu_stamp();
    fullscreen_draw(
        ctx.encoder,
        &ctx.resources,
        "dlaa edge",
        &ctx.resources.dlaa_edge_pipeline,
        ctx.resources.dlaa_edge_group(),
        &ctx.resources.rt.dlaa,
        CLEAR_BLACK,
        stamp,
    );
}

pub fn run_fuse(ctx: &mut FrameContext) {
    if ctx.snapshot.post.dlaa_strength == 0.0 {
        ctx.note_skip("DLAA выключен (strength = 0)");
        return;
    }
    ctx.note_pass("dlaa fuse");
    let stamp = ctx.gpu_stamp();
    fullscreen_draw(
        ctx.encoder,
        &ctx.resources,
        "dlaa fuse",
        &ctx.resources.dlaa_fuse_pipeline,
        ctx.resources.dlaa_fuse_group(),
        &ctx.resources.rt.intermediate,
        CLEAR_BLACK,
        stamp,
    );
}
