//! `probe_prefilter` — GGX-конволюция reflection-пробы (план «аналог HDRP»,
//! Этап 4): сырой захват граней (mip0 слота, probe_capture) → мипы 1..
//! того же слоя (shaders/probe_prefilter.wgsl, estimator паритетен
//! env_spec_bake). Сразу после probe_capture: в кадре пробу сэмплят
//! gi_apply/ssr_fallback — читать надо уже префильтрованную цепочку.

use crate::stage::FrameContext;

pub fn run(ctx: &mut FrameContext) {
    let slot = ctx.resources.probe_capture_slot;
    if slot < 0 {
        ctx.note_skip("probes выключены/нет проб");
        return;
    }
    ctx.note_pass("probe prefilter");
    let stamp = ctx.gpu_stamp_compute();
    {
        let mut c = ctx
            .encoder
            .begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("probe prefilter"),
                timestamp_writes: stamp,
            });
        c.set_pipeline(&ctx.resources.probe_prefilter_pipeline);
        c.set_bind_group(0, &ctx.resources.probe_prefilter_groups[slot as usize], &[]);
        // 128²/64 × 6 граней × PROBE_CUBE_MIPS; лишние нити крупных мипов
        // выходят по размеру уровня внутри шейдера (паритет env_spec).
        c.dispatch_workgroups(
            crate::resources::PROBE_CUBE_SIZE / 8,
            crate::resources::PROBE_CUBE_SIZE / 8,
            6 * crate::resources::PROBE_CUBE_MIPS,
        );
    }
}
