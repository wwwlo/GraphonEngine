//! `gi_trace`, `gi_apply` — SSRTGI «полный картофель» (Tiny Glade, фаза 3).
//!
//! Трассировка в ¼ разрешении: 1 косинус-луч на тексель, мапч по глубине
//! (пересечение по смене знака), попадание — радианс сцены с SSR, промах —
//! процедурное небо. Направление вращается по кадру — шум дожимает TAA.
//! Применение: косинус-боссинг (irradiance × albedo × k) в gi_applied,
//! вход тумана. BVH-фолбэк промахов и глубинная фильтрация апсемпла —
//! фаза 4 (сейчас это честно зафиксировано в спеке).

use crate::stage::{CLEAR_BLACK, fullscreen_draw, FrameContext};

// Webray-непрямое освещение (фаза 5e) живёт в отдельной ветке
// pathtrace.wgsl + стадии indirect_apply; подавление двойного учёта SSRTGI —
// через extract() (gi_enabled && !indirect_enabled → frame.post.z = 0),
// сами стадии gi_trace/gi_apply всегда идут: gi_apply — ещё и проход
// сцены в gi_applied (вход тумана), его пропуск ломает цепочку.

pub fn run_trace(ctx: &mut FrameContext) {
    ctx.note_pass("gi trace");
    let rt = &ctx.resources.rt;
    fullscreen_draw(ctx.encoder, &ctx.resources,
        "gi trace",
        &ctx.resources.gi_trace_pipeline,
        ctx.resources.gi_trace_group(),
        &rt.gi,
        CLEAR_BLACK,
    );
}

pub fn run_apply(ctx: &mut FrameContext) {
    ctx.note_pass("gi apply");
    let rt = &ctx.resources.rt;
    fullscreen_draw(ctx.encoder, &ctx.resources,
        "gi apply",
        &ctx.resources.gi_apply_pipeline,
        ctx.resources.gi_apply_group(),
        &rt.gi_applied,
        CLEAR_BLACK,
    );
}
