//! `lens_flares` — anamorphic + sun lens flares (Beautify, ¼-res аддитив).
//!
//! Источник — выход TAA по паритету; композит аддит ¼-текстуру до тонмапа.
//! Обе интенсивности нулевые → пропуск (текстура нулевая с создания).

use crate::stage::{fullscreen_draw, FrameContext, CLEAR_BLACK};

pub fn run(ctx: &mut FrameContext) {
    if ctx.snapshot.post.flare_intensity <= 0.0 && ctx.snapshot.post.anamorphic_intensity <= 0.0 {
        ctx.note_skip("Flares выключены (интенсивности 0)");
        return;
    }
    let parity = (ctx.frame_index % 2) as u32;
    let stamp = ctx.gpu_stamp("lens flares");
    fullscreen_draw(
        ctx.encoder,
        &ctx.resources,
        "lens flares",
        &ctx.resources.flares_pipeline,
        ctx.resources.flares_group(parity),
        &ctx.resources.rt.flares,
        CLEAR_BLACK,
        stamp,
    );
}
