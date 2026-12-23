//! `ssao` (стадия) — GTAO: XeGTAO-подобный compute-пасс в полном разрешении,
//! полная замена прежнего фрагментного SSAO. Три compute-пасса: интеграл
//! (глубина + нормали GBuffer1 → ao_raw), денойз ×2 (ao_raw → ao_hist →
//! rt.ssao). Потребители (deferred_light, композит mode 3, gi_apply) читают
//! rt.ssao как раньше; остаточный шум давит TAA.

use std::sync::atomic::{AtomicBool, Ordering};

use crate::stage::{ComputeEncoder, FrameContext};

const WORKGROUP: u32 = 8;

// The full-size AO view outlives frames. An off transition must write white once;
// subsequent disabled frames can reuse it without any GPU dispatch. A resized RT
// starts invalid and an enabled frame invalidates the neutral contents again.
fn should_encode_gtao(enabled: bool, neutralized: &AtomicBool) -> bool {
    if enabled {
        neutralized.store(false, Ordering::Relaxed);
        true
    } else {
        !neutralized.swap(true, Ordering::Relaxed)
    }
}

/// Один и тот же GTAO-стек кодируется и в graphics-энкодер (sync-путь), и в
/// ComputeCommandEncoder (native async compute): интерфейс — [`ComputeEncoder`].
pub fn run<E: ComputeEncoder>(ctx: &mut FrameContext<'_, E>) {
    if !should_encode_gtao(
        ctx.snapshot.ssao.enabled,
        &ctx.resources.rt.ssao_neutralized,
    ) {
        return;
    }
    let (w, h) = ctx.target_size;
    let (gw, gh) = (w.div_ceil(WORKGROUP), h.div_ceil(WORKGROUP));

    // Интеграл видимости: Algorithm 1 GTAO → ao_raw.
    {
        let stamp = ctx.gpu_stamp_compute("gtao main");
        let mut pass = ctx
            .encoder
            .begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("gtao main"),
                timestamp_writes: stamp,
            });
        pass.set_pipeline(
            ctx.resources
                .gtao_main_pipeline
                .get_for(crate::stage::needs_rtao(ctx.snapshot), ctx.resources.terrain_sdf_published),
        );
        pass.set_bind_group(0, ctx.resources.frame_group_compute(), &[]);
        pass.set_bind_group(1, ctx.resources.gtao_main_group(), &[]);
        if let Some(native) = &ctx.resources.native_rt {
            pass.set_bind_group(2, &native.group, &[]);
        }
        pass.dispatch_workgroups(gw, gh, 1);
    }
    if let Some(filter) = ctx
        .resources
        .rt
        .signal_filters
        .as_ref()
        .and_then(|f| f.ao.as_ref())
        .filter(|_| ctx.snapshot.ssao.enabled)
    {
        ctx.note_pass("GTAO variance-guided atrous");
        filter.run_ao(ctx.encoder, ctx.resources.frame_group_compute());
        return;
    }
    // Денойз 1 (промежуточный beta): ao_raw → ao_hist.
    {
        let stamp = ctx.gpu_stamp_compute("gtao denoise");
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
    {
        let stamp = ctx.gpu_stamp_compute("gtao denoise final");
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

#[cfg(test)]
mod tests {
    use super::should_encode_gtao;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn disabled_gtao_neutralizes_once_and_skips_steady_state() {
        let neutralized = AtomicBool::new(false);
        assert!(should_encode_gtao(false, &neutralized));
        assert!(!should_encode_gtao(false, &neutralized));
        assert!(!should_encode_gtao(false, &neutralized));

        assert!(should_encode_gtao(true, &neutralized));
        assert!(should_encode_gtao(true, &neutralized));
        assert!(should_encode_gtao(false, &neutralized));
        assert!(!should_encode_gtao(false, &neutralized));

        // A custom AO stack may overwrite the output even while GTAO is off.
        neutralized.store(false, Ordering::Relaxed);
        assert!(should_encode_gtao(false, &neutralized));
        assert!(!should_encode_gtao(false, &neutralized));

        // Resizing creates a new, uninitialized AO render target.
        assert!(should_encode_gtao(false, &AtomicBool::new(false)));
    }
}
