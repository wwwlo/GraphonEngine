//! `ssao` (стадия) — GTAO: XeGTAO-подобный compute-пасс в полном разрешении,
//! полная замена прежнего фрагментного SSAO. Три compute-пасса: интеграл
//! (глубина + нормали GBuffer1 → ao_raw), денойз ×2 (ao_raw → ao_hist →
//! rt.ssao). Потребители (deferred_light, композит mode 3, gi_apply) читают
//! rt.ssao как раньше; остаточный шум давит TAA.

use crate::stage::FrameContext;

const WORKGROUP: u32 = 8;

pub fn run(ctx: &mut FrameContext) {
    let (w, h) = ctx.target_size;
    let (gw, gh) = (w.div_ceil(WORKGROUP), h.div_ceil(WORKGROUP));

    // Интеграл видимости: Algorithm 1 GTAO → ao_raw.
    ctx.note_pass("gtao main");
    {
        let stamp = ctx.gpu_stamp_compute();
        let mut pass = ctx
            .encoder
            .begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("gtao main"),
                timestamp_writes: stamp,
            });
        pass.set_pipeline(&ctx.resources.gtao_main_pipeline);
        pass.set_bind_group(0, ctx.resources.frame_group_compute(), &[]);
        pass.set_bind_group(1, ctx.resources.gtao_main_group(), &[]);
        pass.dispatch_workgroups(gw, gh, 1);
    }
    // Денойз 1 (промежуточный beta): ao_raw → ao_hist.
    ctx.note_pass("gtao denoise");
    {
        let stamp = ctx.gpu_stamp_compute();
        let mut pass = ctx
            .encoder
            .begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("gtao denoise"),
                timestamp_writes: stamp,
            });
        pass.set_pipeline(&ctx.resources.gtao_denoise_pipeline);
        pass.set_bind_group(0, ctx.resources.frame_group_compute(), &[]);
        pass.set_bind_group(1, ctx.resources.gtao_denoise_a_group(), &[]);
        pass.dispatch_workgroups(gw, gh, 1);
    }
    // Денойз 2 (финальный beta): ao_hist → rt.ssao.
    ctx.note_pass("gtao denoise final");
    {
        let stamp = ctx.gpu_stamp_compute();
        let mut pass = ctx
            .encoder
            .begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("gtao denoise final"),
                timestamp_writes: stamp,
            });
        pass.set_pipeline(&ctx.resources.gtao_denoise_final_pipeline);
        pass.set_bind_group(0, ctx.resources.frame_group_compute(), &[]);
        pass.set_bind_group(1, ctx.resources.gtao_denoise_b_group(), &[]);
        pass.dispatch_workgroups(gw, gh, 1);
    }
}
