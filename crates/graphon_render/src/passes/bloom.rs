//! `bloom_down`, `bloom_up` — bloom пирамидой (пост-стек Beautify).
//!
//! Даунсемпл 5 уровней (½…1/32) из выхода TAA с bright-pass на первом,
//! затем прогрессивный tent-апсемпл с ре-аддом слоёв; финальный up0 (½-res)
//! читает композит и аддит до тонмапа. Интенсивность 0 — стадии пропускают
//! (приём тумана: выключенный эффект не меняет картинку).

use crate::stage::{fullscreen_draw, FrameContext, CLEAR_BLACK};

pub fn run_down(ctx: &mut FrameContext) {
    if ctx.snapshot.post.bloom_intensity <= 0.0 {
        ctx.note_skip("Bloom выключен (интенсивность 0)");
        return;
    }
    let parity = (ctx.frame_index % 2) as usize;
    for i in 0..5 {
        ctx.note_pass(format!("bloom down {i}"));
    }
    let targets = [
        &ctx.resources.rt.bloom_d0,
        &ctx.resources.rt.bloom_d1,
        &ctx.resources.rt.bloom_d2,
        &ctx.resources.rt.bloom_d3,
        &ctx.resources.rt.bloom_d4,
    ];
    for (i, target) in targets.iter().enumerate() {
        // Уровень 0 читает выход TAA по паритету (как композит), далее —
        // предыдущий мип.
        let group = ctx
            .resources
            .bloom_down_group(if i == 0 { parity } else { i + 1 });
        let pipeline = if i == 0 {
            &ctx.resources.bloom_down0_pipeline
        } else {
            &ctx.resources.bloom_down_pipeline
        };
        let stamp = ctx.gpu_stamp();
        fullscreen_draw(
            ctx.encoder,
            &ctx.resources,
            &format!("bloom down {i}"),
            pipeline,
            group,
            target,
            CLEAR_BLACK,
            stamp,
        );
    }
}

pub fn run_up(ctx: &mut FrameContext) {
    if ctx.snapshot.post.bloom_intensity <= 0.0 {
        ctx.note_skip("Bloom выключен (интенсивность 0)");
        return;
    }
    // up3 = tent(d4)+d3 … up0 = tent(u1)+d0; композит читает up0.
    for j in 0..4 {
        ctx.note_pass(format!("bloom up {j}"));
    }
    let targets = [
        &ctx.resources.rt.bloom_u3,
        &ctx.resources.rt.bloom_u2,
        &ctx.resources.rt.bloom_u1,
        &ctx.resources.rt.bloom_u0,
    ];
    for (j, target) in targets.iter().enumerate() {
        let stamp = ctx.gpu_stamp();
        fullscreen_draw(
            ctx.encoder,
            &ctx.resources,
            &format!("bloom up {j}"),
            &ctx.resources.bloom_up_pipeline,
            ctx.resources.bloom_up_group(j),
            target,
            CLEAR_BLACK,
            stamp,
        );
    }
}
