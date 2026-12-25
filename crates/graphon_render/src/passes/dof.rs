//! Depth of field: sample the current HDR color and depth into independent scratch.
use crate::snapshot::PostEffect;
use crate::stage::{fullscreen_draw, FrameContext, CLEAR_BLACK};

pub fn run(ctx: &mut FrameContext) {
    if !(ctx.snapshot.post.dof_max_coc > 0.0) {
        ctx.note_skip("DoF выключен (max_coc = 0)");
        return;
    }
    let source = ctx.post_plan.input(PostEffect::DepthOfField);
    let stamp = ctx.gpu_stamp("dof");
    fullscreen_draw(
        ctx.encoder,
        ctx.resources,
        "dof",
        &ctx.resources.dof_pipeline,
        ctx.resources.dof_group(source.binding(ctx.frame_index)),
        source.next_target(&ctx.resources.rt),
        CLEAR_BLACK,
        stamp,
    );
}
