//! `lens_flares` — anamorphic + sun lens flares (Beautify, ¼-res аддитив).
//!
//! Источник — HDR на позиции Flares; композит аддит ¼-текстуру до тонмапа.
//! Обе интенсивности нулевые → пропуск (текстура нулевая с создания).

use crate::stage::{fullscreen_draw, FrameContext, CLEAR_BLACK};

pub fn run(ctx: &mut FrameContext) {
    if ctx.snapshot.post.flare_intensity <= 0.0 && ctx.snapshot.post.anamorphic_intensity <= 0.0 {
        ctx.note_skip("Flares выключены (интенсивности 0)");
        return;
    }
    let input = ctx.post_plan.input(crate::snapshot::PostEffect::LensFlares).binding(ctx.frame_index);
    let stamp = ctx.gpu_stamp("lens flares");
    fullscreen_draw(
        ctx.encoder,
        &ctx.resources,
        "lens flares",
        &ctx.resources.flares_pipeline,
        ctx.resources.flares_group(input),
        &ctx.resources.rt.flares,
        CLEAR_BLACK,
        stamp,
    );
}
