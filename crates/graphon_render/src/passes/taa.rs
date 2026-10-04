//! `taa` — temporal AA после лайтинга, до поста (Flax).
//!
//! Джиттер проекции навешивается на CPU (stage.rs, Гальтон 2/3);
//! здесь — репроекция по prev_view_proj, клампинг истории по 3×3
//! окрестности, ping-pong history по паритету кадра.

use crate::stage::{CLEAR_BLACK, fullscreen_draw, FrameContext};

pub fn run(ctx: &mut FrameContext) {
    let parity = (ctx.frame_index % 2) as u32;
    ctx.note_pass("taa");
    let out = ctx.resources.taa_out_view(parity);
    fullscreen_draw(ctx.encoder, &ctx.resources,
        "taa",
        &ctx.resources.taa_pipeline,
        ctx.resources.taa_group(parity),
        out,
        CLEAR_BLACK,
    );
}
