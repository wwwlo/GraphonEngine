//! HDR optical flare producer at the user-selected position in the post stack.
//! The authored directional streak replaces only the legacy horizontal component;
//! the sun ghosts/halo keep their existing drawing path and depth/occlusion rules.
use crate::stage::{fullscreen_draw, FrameContext, CLEAR_BLACK};

pub fn run(ctx: &mut FrameContext) {
    let post = &ctx.snapshot.post;
    let override_legacy =
        ctx.snapshot.debug_view == crate::DebugView::Final && post.anamorphic_streaks.enabled;
    let draw_legacy =
        post.flare_intensity > 0.0 || (!override_legacy && post.anamorphic_intensity > 0.0);
    let streaks = ctx.resources.advanced_post.streaks.as_ref();
    if !draw_legacy && streaks.is_none() {
        ctx.note_skip("Lens flares and anamorphic streaks disabled");
        return;
    }
    let input = ctx
        .post_plan
        .input(crate::snapshot::PostEffect::LensFlares)
        .binding(ctx.frame_index);
    if draw_legacy {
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
    if let Some(gpu) = streaks {
        gpu.encode(ctx, input, draw_legacy);
    }
}
