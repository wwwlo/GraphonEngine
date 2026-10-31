//! `depth_pyramid` — пирамида глубины (этап 34b).
//!
//! Сид уровня 0 из главной глубины и max-даунсемпл 2×2 по мипам; композит
//! читает мип 3 (bgl_composite b19), GTAO сэмплирует глубину с мипов для
//! дальних сэмплов (стабилизация против квантования Depth32Float). Заполняется
//! КАЖДЫЙ кадр — пирамида входит в кадр стоимостью пары диспатчей.

use crate::stage::FrameContext;

pub fn run(ctx: &mut FrameContext) {
    let (w, h) = ctx.target_size;

    // Сид: главная глубина (texture_depth_2d) → уровень 0.
    ctx.note_pass("depth pyramid seed");
    {
        let stamp = ctx.gpu_stamp_compute();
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
        ctx.note_pass(format!("depth pyramid downsample {level}"));
        let stamp = ctx.gpu_stamp_compute();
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
