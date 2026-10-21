//! `sky` — небо прямо в LightBuffer (emissive-семантика Flax).
//!
//! Фаза 1: процедурный градиент + солнечный диск; перекрытие проверяется
//! вручную по depth (textureLoad + discard), без depth-attachment.
//! Фаза 2: скайбокс-кубмапа, LUT-атмосфера (Unigine Common Pass / Bevy).

use crate::stage::{fullscreen_draw, FrameContext};

pub fn run(ctx: &mut FrameContext) {
    ctx.note_pass("sky");
    fullscreen_draw(
        ctx.encoder,
        &ctx.resources,
        "sky",
        &ctx.resources.sky_pipeline,
        ctx.resources.sky_group(),
        &ctx.resources.rt.light_buffer,
        wgpu::LoadOp::Load,
    );
}
