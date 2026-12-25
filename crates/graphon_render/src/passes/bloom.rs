//! `bloom_down`, `bloom_up` — bloom пирамидой (пост-стек Beautify).
//!
//! Даунсемпл BLOOM_DOWN_LEVELS уровней (½…1/32) из выбранного HDR с bright-pass
//! на первом, затем прогрессивный tent-апсемпл BLOOM_UP_LEVELS уровней с
//! ре-аддом слоёв; финальный up (½-res) читает композит и аддит до тонмапа.
//! Интенсивность 0 — стадии пропускают (приём тумана: выключенный эффект не
//! меняет картинку).

use crate::resources::{BLOOM_DOWN_LEVELS, BLOOM_UP_LEVELS};
use crate::stage::{fullscreen_draw, FrameContext, CLEAR_BLACK};

pub fn run_down(ctx: &mut FrameContext) {
    if ctx.snapshot.post.bloom_intensity <= 0.0 {
        ctx.note_skip("Bloom выключен (интенсивность 0)");
        return;
    }
    let input = ctx
        .post_plan
        .input(crate::snapshot::PostEffect::Bloom)
        .binding(ctx.frame_index);
    for i in 0..BLOOM_DOWN_LEVELS {
        // Метка пасса и его пара таймстампов — одной строкой (см.
        // FrameContext::gpu_stamp), порядок note_pass больше не важен.
        let stamp = ctx.gpu_stamp(format!("bloom down {i}"));
        // Уровень 0 читает HDR на позиции Bloom в стеке, далее —
        // предыдущий мип.
        let target = &ctx.resources.rt.bloom_down[i];
        let group = ctx
            .resources
            .bloom_down_group(if i == 0 { input } else { i + 3 });
        let pipeline = if i == 0 {
            &ctx.resources.bloom_down0_pipeline
        } else {
            &ctx.resources.bloom_down_pipeline
        };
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
    // up[0] = tent(d4)+d3 … up[последний] = tent(u1)+d0; композит читает
    // последний (½-res).
    for j in 0..BLOOM_UP_LEVELS {
        let res = ctx.resources;
        if let Some(dirt) = res
            .advanced_post
            .dirt
            .as_ref()
            .filter(|_| j + 1 == BLOOM_UP_LEVELS)
        {
            let stamp = ctx.gpu_stamp("bloom up lens dirt");
            dirt.draw(
                ctx.encoder,
                res.frame_group(),
                res.bloom_up_group(j),
                &res.rt.bloom_up[j],
                stamp,
            );
            continue;
        }
        let stamp = ctx.gpu_stamp(format!("bloom up {j}"));
        let target = &ctx.resources.rt.bloom_up[j];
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
