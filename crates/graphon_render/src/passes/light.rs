//! `deferred_light` — накопление света в LightBuffer по GBuffer.
//!
//! Фаза 1: один фуллскрин-пасс — направленный свет с CSM-тенями (GGX) +
//! полусферный ambient + цикл до 8 точечных света. Аддитивный блендинг
//! поверх emissive, уже лежащего в LightBuffer (приём Flax).
//! Фаза 3: объёмы-сферы и кластеризация на GPU (уроки Flax/Bevy).

use crate::stage::{fullscreen_draw, FrameContext};

pub fn run(ctx: &mut FrameContext) {
    let parity = (ctx.frame_index % 2) as u32;
    ctx.note_pass("deferred light");
    fullscreen_draw(ctx.encoder, &ctx.resources,
        "deferred light",
        &ctx.resources.light_pipeline,
        ctx.resources.light_group(parity),
        &ctx.resources.rt.light_buffer,
        wgpu::LoadOp::Load,
    );
}
