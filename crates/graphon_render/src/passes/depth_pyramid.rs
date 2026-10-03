//! `depth_pyramid` — пирамида глубины (этап 34b, debug DepthPyramid).
//!
//! Сид уровня 0 из главной глубины и max-даунсемпл 2×2 по мипам; композит
//! читает мип 3 (bgl_composite b19). Пасс работает только в режиме
//! DepthPyramid — в остальных кадрах пирамида не тратится.

use crate::debug_view::DebugView;
use crate::stage::FrameContext;

pub fn run(ctx: &mut FrameContext) {
    if ctx.snapshot.debug_view != DebugView::DepthPyramid {
        return;
    }
    let (w, h) = ctx.target_size;

    // Сид: главная глубина (texture_depth_2d) → уровень 0.
    {
        let mut pass = ctx.encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("depth pyramid seed"),
            timestamp_writes: None,
        });
        pass.set_pipeline(&ctx.resources.depth_pyramid_seed_pipeline);
        pass.set_bind_group(0, ctx.resources.depth_pyramid_seed_group(), &[]);
        pass.dispatch_workgroups(w.div_ceil(8), h.div_ceil(8), 1);
    }

    // Даунсемпл: уровень i читает i-1, пишет i; размеры ужимаются вдвое.
    for level in 1..ctx.resources.depth_pyramid_levels() {
        let lw = (w >> level).max(1);
        let lh = (h >> level).max(1);
        let mut pass = ctx.encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("depth pyramid downsample"),
            timestamp_writes: None,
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
