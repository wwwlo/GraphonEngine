//! `tessellate` — compute-тесселяция: подразделение треугольников сеткой
//! n×n и выдавливание по текстуре высот (shaders/tessellate.wgsl, топология
//! — зеркало tess.rs). План кадра (prepare) создаёт TessGpuState и ставит
//! `pending`; этот пасс заполняет буферы один раз (Static) или каждый кадр
//! (Dynamic, время — в uniform-параметрах). Цепная стадия 2 — второй
//! диспатч ТОГО ЖЕ шейдера поверх выхода стадии 1 (src/dst меняются
//! бинд-группой, см. rebuild_tess_group); рисует effective-буферы активной
//! стадии (gbuffer: слот LOD0 меша заменяется ими, формат [f32;16] тот же —
//! пайплайны не меняются).

use crate::resources::UNIFORM_SLOT_BYTES;
use crate::stage::FrameContext;

pub fn run(ctx: &mut FrameContext) {
    let jobs = ctx.resources.tess_jobs();
    if jobs.is_empty() {
        ctx.note_skip("нет мешей с тесселяцией");
        return;
    }
    if !ctx.resources.tess_prepared_for_rt {
        let stamp = ctx.gpu_stamp_compute("tessellate");
        encode_jobs(ctx.encoder, ctx.resources, &jobs, stamp);
    } else {
        ctx.note_pass("tessellate (RT preparation)");
    }
    for (id, _, _) in jobs {
        // `pending` снимает владелец после join диапазонов (ресурсы кадра в
        // энкоде только для чтения — этап 4, параллельный энкод).
        ctx.side_effects.tess_done.push(id);
    }
}

/// The same compute dispatches can run in the upload encoder when RT needs
/// the displaced geometry before BLAS refit. The regular stage must not
/// regenerate the buffers in that case.
pub(crate) fn encode_jobs(
    encoder: &mut wgpu::CommandEncoder,
    resources: &crate::resources::FrameResources,
    jobs: &[(crate::mesh::MeshId, u64, u64)],
    stamp: Option<wgpu::ComputePassTimestampWrites<'_>>,
) {
    // Стадии — в РАЗНЫХ compute-пассах: wgpu не гарантирует видимость записей
    // стадии 1 внутри того же пасса для чтения стадией 2 (одна память под
    // разными группами) — отдельный пасс даёт полный барьер.
    {
        let mut pass = encoder
            .begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("tessellate stage1"),
                timestamp_writes: stamp,
            });
        pass.set_pipeline(&resources.tessellate_pipeline);
        for (id, stage1_threads, _) in jobs {
            if *stage1_threads == 0 {
                continue;
            }
            let st = resources
                .tess_state(*id)
                .expect("tess_jobs отдаёт только живые состояния");
            let group = st
                .group
                .as_ref()
                .expect("группа тесселяции собирается в prepare");
            pass.set_bind_group(0, group, &[(id.0 as u64 * 2 * UNIFORM_SLOT_BYTES) as u32]);
            // Один тред на суб-треугольник.
            pass.dispatch_workgroups(
                stage1_threads.div_ceil(crate::stage::CULL_WORKGROUP as u64) as u32,
                1,
                1,
            );
        }
    }
    {
        let mut pass = encoder
            .begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("tessellate stage2"),
                timestamp_writes: None,
            });
        pass.set_pipeline(&resources.tessellate_pipeline);
        for (id, _, stage2_threads) in jobs {
            if *stage2_threads == 0 {
                continue;
            }
            let st = resources
                .tess_state(*id)
                .expect("tess_jobs отдаёт только живые состояния");
            let group2 = st
                .group2
                .as_ref()
                .expect("группа стадии 2 собирается в prepare");
            pass.set_bind_group(
                0,
                group2,
                &[(id.0 as u64 * 2 * UNIFORM_SLOT_BYTES + UNIFORM_SLOT_BYTES) as u32],
            );
            pass.dispatch_workgroups(
                stage2_threads.div_ceil(crate::stage::CULL_WORKGROUP as u64) as u32,
                1,
                1,
            );
        }
    }
}
