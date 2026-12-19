//! `depth_pyramid` — пирамида глубины (этап 34b).
//!
//! Сид уровня 0 из главной глубины и max-даунсемпл 2×2 по мипам; композит
//! читает мип 3 (bgl_composite b19), GTAO сэмплирует глубину с мипов для
//! дальних сэмплов (стабилизация против квантования Depth32Float). Заполняется
//! КАЖДЫЙ кадр — пирамида входит в кадр стоимостью пары диспатчей.

use crate::resources::mip_chain::{DepthMipChain, MipLabels, MipPassLayout};
use crate::stage::FrameContext;

pub fn run(ctx: &mut FrameContext) {
    // Graphics prefix: read the opaque depth, not the merged glass depth.
    if !ctx.resources.frame_two_phase && ctx.snapshot.occlusion.active(ctx.snapshot.instances.len())
    {
        build_occlusion_hiz(ctx, "history MAX Hi-Z");
    }

    let levels = ctx.resources.depth_pyramid_levels();
    let stamps: Vec<_> = std::iter::once(ctx.gpu_stamp_compute("depth pyramid seed"))
        .chain(
            (1..levels)
                .map(|level| ctx.gpu_stamp_compute(format!("depth pyramid downsample {level}"))),
        )
        .collect();
    DepthMipChain {
        size: ctx.target_size,
        seed: (
            &ctx.resources.depth_pyramid_seed_pipeline,
            ctx.resources.depth_pyramid_seed_group(),
        ),
        down: (
            &ctx.resources.depth_pyramid_down_pipeline,
            ctx.resources.depth_pyramid_down_groups(),
        ),
    }
    .encode(
        ctx.encoder,
        MipLabels {
            chain: "depth pyramid",
            seed: "depth pyramid seed",
            down: "depth pyramid downsample",
        },
        stamps,
        MipPassLayout::for_timer(ctx.gpu_timer),
    );
}

/// Reuse the hierarchy in place after early classification has consumed history.
pub(crate) fn build_occlusion_hiz(ctx: &mut FrameContext, label: &str) {
    let levels = ctx.resources.rt.occlusion_hiz.levels();
    let stamps: Vec<_> = (0..levels)
        .map(|level| ctx.gpu_stamp_compute(format!("{label} mip {level}")))
        .collect();
    ctx.resources.rt.occlusion_hiz.run(
        ctx.encoder,
        stamps,
        MipPassLayout::for_timer(ctx.gpu_timer),
    );
}
