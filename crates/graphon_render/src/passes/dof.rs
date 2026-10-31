//! `dof` — Depth of Field v1 (Beautify «Blur»).
//!
//! Читает выход TAA (после shader_post) + главную глубину, пишет post_a и
//! возвращает блитом в выход TAA (паттерн readback цепочки SG4 — читать и
//! писать одну текстуру нельзя). max_coc = 0 → пропуск.

use crate::stage::{fullscreen_draw, FrameContext, CLEAR_BLACK};

pub fn run(ctx: &mut FrameContext) {
    if ctx.snapshot.post.dof_max_coc <= 0.0 {
        ctx.note_skip("DoF выключен (max_coc = 0)");
        return;
    }
    let parity = (ctx.frame_index % 2) as u32;
    {
        ctx.note_pass("dof");
        let stamp = ctx.gpu_stamp();
        fullscreen_draw(
            ctx.encoder,
            &ctx.resources,
            "dof",
            &ctx.resources.dof_pipeline,
            ctx.resources.dof_group(parity),
            &ctx.resources.rt.post_a,
            CLEAR_BLACK,
            stamp,
        );
    }
    // Readback: post_a → выход TAA (штатный блит bgl_blit).
    ctx.note_pass("dof readback");
    let taa_out = ctx.resources.taa_out_view(parity);
    let stamp = ctx.gpu_stamp();
    fullscreen_draw(
        ctx.encoder,
        &ctx.resources,
        "dof readback",
        &ctx.resources.post_blit_pipeline,
        ctx.resources.post_blit_group(),
        taa_out,
        CLEAR_BLACK,
        stamp,
    );
}
