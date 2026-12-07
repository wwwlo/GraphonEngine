//! Variance-guided CSM resolve. A true return replaces legacy blur/TAA.

use crate::stage::FrameContext;

pub(crate) fn run(ctx: &mut FrameContext) -> bool {
    let Some(denoiser) = &ctx.resources.rt.shadow_denoiser else {
        return false;
    };
    let frame = ctx.resources.frame_group_compute();
    let stamp = ctx.gpu_stamp_compute("shadow VGSF temporal / variance");
    denoiser.encode(ctx.encoder, frame, stamp);
    if denoiser.iterations() > 0 && denoiser.settings().adaptive_tiles {
        let stamp = ctx.gpu_stamp_compute("shadow VGSF tile classify");
        denoiser.classify(ctx.encoder, stamp);
    }
    for iteration in 0..denoiser.iterations() {
        let overhead = if denoiser.settings().adaptive_tiles {
            ["compact", "indirect args", "copy"]
                .map(|part| ctx.gpu_stamp_compute(format!("shadow VGSF {part} {}", iteration + 1)))
        } else {
            [None, None, None]
        };
        let stamp = ctx.gpu_stamp_compute(format!("shadow VGSF atrous {}", iteration + 1));
        denoiser.filter(ctx.encoder, frame, iteration, stamp, overhead);
    }
    let stamp = ctx.gpu_stamp("shadow VGSF resolve");
    let target = if ctx.frame_index % 2 == 0 {
        &ctx.resources.rt.csm_hist_a
    } else {
        &ctx.resources.rt.csm_hist_b
    };
    denoiser.resolve(ctx.encoder, target, stamp);
    true
}
