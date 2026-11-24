//! `gi_trace`, `gi_apply` — SSRTGI «полный картофель» (Tiny Glade, фаза 3).
//!
//! Трассировка в ¼ разрешении: 1 косинус-луч на тексель, мапч по глубине
//! (пересечение по смене знака), попадание — радианс сцены с SSR, промах —
//! процедурное небо. Направление вращается по кадру — шум дожимает TAA.
//! Применение: косинус-боссинг (irradiance × albedo × k) в gi_applied,
//! вход тумана. BVH-фолбэк промахов и глубинная фильтрация апсемпла —
//! фаза 4 (сейчас это честно зафиксировано в спеке).

use crate::stage::{fullscreen_draw, FrameContext, CLEAR_BLACK};

// Webray-непрямое освещение (фаза 5e) живёт в отдельной ветке
// pathtrace.wgsl + стадии indirect_apply; подавление двойного учёта SSRTGI —
// через extract() (gi_enabled && !indirect_enabled → frame.post.z = 0).
// Обе стадии всё равно идут каждый кадр, но при post.z = 0 шейдер gi_trace
// рано выходит нулём (весь марш — ~7.5 мс GPU впустую), а gi_apply идти
// обязан: это ещё и проход сцены в gi_applied (вход тумана), его пропуск
// ломает цепочку.

pub fn run_trace(ctx: &mut FrameContext) {
    ctx.note_pass("gi trace");
    let parity = (ctx.frame_index % 2) as u32;
    let rt = &ctx.resources.rt;
    let stamp = ctx.gpu_stamp();
    fullscreen_draw(
        ctx.encoder,
        &ctx.resources,
        "gi trace",
        &ctx.resources.gi_trace_pipeline,
        ctx.resources.gi_trace_group(parity),
        &rt.gi,
        CLEAR_BLACK,
        stamp,
    );

    // Временнóе накопление (accumulate_gi в gi_trace.wgsl): копия свежего
    // кадра в историю для блендинга следующего. ¼-разрешение — копия
    // копеечная, идёт всегда (при выключенном тогле шейдер пишет свежий
    // сэмпл без блендинга, история просто не используется).
    // GI-таргеты — ¼ от полного размера (развязаны от internal), берём
    // фактические размеры текстуры: формула ¼-разрешения живёт только тут
    // и в render_targets.rs.
    let size = (rt.gi_tex.width(), rt.gi_tex.height());
    ctx.encoder.copy_texture_to_texture(
        rt.gi_tex.as_image_copy(),
        rt.gi_hist_tex.as_image_copy(),
        wgpu::Extent3d {
            width: size.0.max(1),
            height: size.1.max(1),
            depth_or_array_layers: 1,
        },
    );
}

pub fn run_apply(ctx: &mut FrameContext) {
    ctx.note_pass("gi apply");
    let parity = (ctx.frame_index % 2) as u32;
    let rt = &ctx.resources.rt;
    let stamp = ctx.gpu_stamp();
    fullscreen_draw(
        ctx.encoder,
        &ctx.resources,
        "gi apply",
        &ctx.resources.gi_apply_pipeline,
        ctx.resources.gi_apply_group(parity),
        // gi_applied несёт мип-цепочку (размытие проб стекла) — attachment
        // обязан быть single-mip: пишем вью уровня 0.
        &rt.gi_applied_mips[0],
        CLEAR_BLACK,
        stamp,
    );
}
