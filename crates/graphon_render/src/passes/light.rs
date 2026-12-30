//! `deferred_light` — накопление света в LightBuffer по GBuffer.
//!
//! Фаза 1: один фуллскрин-пасс — направленный свет с CSM-тенями (GGX) +
//! полусферный ambient + цикл до 8 точечных света. Аддитивный блендинг
//! поверх emissive, уже лежащего в LightBuffer (приём Flax).
//! Фаза 3: объёмы-сферы и кластеризация на GPU (уроки Flax/Bevy).

use crate::stage::{fullscreen_draw, FrameContext};

pub fn run(ctx: &mut FrameContext) {
    let parity = (ctx.frame_index % 2) as u32;
    // Универсальный пасс (SG21c): свободный граф заменяет встроенный свет.
    // Несошедшийся граф отсеян в ensure_free_light — здесь Option не
    // встречается вместе с битым пайплайном.
    if ctx.resources.sg_free_light.is_some() {
        let stamp = ctx.gpu_stamp("deferred light (sg free)");
        let free = ctx
            .resources
            .sg_free_light
            .as_ref()
            .expect("проверено выше");
        fullscreen_draw(
            ctx.encoder,
            ctx.resources,
            "deferred light (sg free)",
            &free.pipeline,
            free.group(parity),
            &ctx.resources.rt.light_buffer,
            wgpu::LoadOp::Load,
            stamp,
        );
        return;
    }
    if ctx.resources.sss_diffusion.needed() {
        crate::resources::SssDiffusion::run(ctx, parity);
        return;
    }
    let stamp = ctx.gpu_stamp("deferred light");
    fullscreen_draw(
        ctx.encoder,
        ctx.resources,
        "deferred light",
        if ctx.resources.frame_forward_fill_reuse {
            ctx.resources.prelit_light_pipeline.get()
        } else {
            &ctx.resources.light_pipeline
        },
        ctx.resources.light_group(parity),
        &ctx.resources.rt.light_buffer,
        wgpu::LoadOp::Load,
        stamp,
    );
}
