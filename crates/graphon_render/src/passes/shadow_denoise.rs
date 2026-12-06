//! Variance-guided shadow statistics, recorded before legacy CSM blur/TAA.

use crate::stage::FrameContext;

pub(crate) fn run(ctx: &mut FrameContext) {
    if ctx.resources.rt.shadow_denoiser.is_none() {
        return;
    }
    let stamp = ctx.gpu_stamp_compute("shadow moments / variance");
    if let Some(denoiser) = &ctx.resources.rt.shadow_denoiser {
        denoiser.encode(ctx.encoder, stamp);
    }
}
