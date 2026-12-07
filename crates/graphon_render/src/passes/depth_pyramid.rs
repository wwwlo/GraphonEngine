//! `depth_pyramid` — пирамида глубины (этап 34b).
//!
//! Сид уровня 0 из главной глубины и max-даунсемпл 2×2 по мипам; композит
//! читает мип 3 (bgl_composite b19), GTAO сэмплирует глубину с мипов для
//! дальних сэмплов (стабилизация против квантования Depth32Float). Заполняется
//! КАЖДЫЙ кадр — пирамида входит в кадр стоимостью пары диспатчей.

use crate::stage::FrameContext;

pub fn run(ctx: &mut FrameContext) {
    let (w, h) = ctx.target_size;

    // Graphics prefix: read the opaque depth, not the merged glass depth.
    if !ctx.resources.frame_two_phase && ctx.snapshot.occlusion.active(ctx.snapshot.instances.len())
    {
        build_occlusion_hiz(ctx, "history MAX Hi-Z");
    }

    // Сид: главная глубина (texture_depth_2d) → уровень 0.
    {
        let stamp = ctx.gpu_stamp_compute("depth pyramid seed");
        let mut pass = ctx
            .encoder
            .begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("depth pyramid seed"),
                timestamp_writes: stamp,
            });
        pass.set_pipeline(&ctx.resources.depth_pyramid_seed_pipeline);
        pass.set_bind_group(0, ctx.resources.depth_pyramid_seed_group(), &[]);
        pass.dispatch_workgroups(w.div_ceil(8), h.div_ceil(8), 1);
    }

    // Даунсемпл: уровень i читает i-1, пишет i; размеры ужимаются вдвое.
    for level in 1..ctx.resources.depth_pyramid_levels() {
        let lw = (w >> level).max(1);
        let lh = (h >> level).max(1);
        let stamp = ctx.gpu_stamp_compute(format!("depth pyramid downsample {level}"));
        let mut pass = ctx
            .encoder
            .begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("depth pyramid downsample"),
                timestamp_writes: stamp,
            });
        pass.set_pipeline(&ctx.resources.depth_pyramid_down_pipeline);
        pass.set_bind_group(
            0,
            &ctx.resources.depth_pyramid_down_groups()[(level - 1) as usize],
            &[],
        );
        pass.dispatch_workgroups(lw.div_ceil(8), lh.div_ceil(8), 1);
    }
}

/// Reuse the hierarchy in place after early classification has consumed history.
pub(crate) fn build_occlusion_hiz(ctx: &mut FrameContext, label: &str) {
    let levels = ctx.resources.rt.occlusion_hiz.levels();
    let stamps = (0..levels)
        .map(|level| ctx.gpu_stamp_compute(format!("{label} mip {level}")))
        .collect();
    ctx.resources.rt.occlusion_hiz.run(ctx.encoder, stamps);
}
