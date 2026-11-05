//! `tessellate` — compute-тесселяция: подразделение треугольников сеткой
//! n×n и выдавливание по текстуре высот (shaders/tessellate.wgsl, топология
//! — зеркало tess.rs). План кадра (prepare) создаёт TessGpuState и ставит
//! `pending`; этот пасс заполняет буферы один раз (Static) или каждый кадр
//! (Dynamic, время — в uniform-параметрах). Результат рисует gbuffer:
//! слот LOD0 меша заменяется тесселированными буферами (тот же формат
//! [f32;15] — пайплайны не меняются).

use crate::stage::FrameContext;
use crate::resources::UNIFORM_SLOT_BYTES;

pub fn run(ctx: &mut FrameContext) {
    let jobs = ctx.resources.tess_jobs();
    if jobs.is_empty() {
        ctx.note_skip("нет мешей с тесселяцией");
        return;
    }
    ctx.note_pass("tessellate");
    let stamp = ctx.gpu_stamp_compute();
    {
        let mut pass = ctx
            .encoder
            .begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("tessellate"),
                timestamp_writes: stamp,
            });
        pass.set_pipeline(&ctx.resources.tessellate_pipeline);
        for (id, index_count) in &jobs {
            // Группа собрана в prepare (после ensure_meshes — буферы живые).
            let st = ctx
                .resources
                .tess_state(*id)
                .expect("tess_jobs отдаёт только живые состояния");
            let group = st.group.as_ref().expect("группа тесселяции собирается в prepare");
            pass.set_bind_group(0, group, &[(id.0 as u64 * UNIFORM_SLOT_BYTES) as u32]);
            // index_count/3 = tris·n² — один тред на суб-треугольник.
            pass.dispatch_workgroups((index_count / 3).div_ceil(crate::stage::CULL_WORKGROUP as u64) as u32, 1, 1);
        }
    }
    for (id, _) in jobs {
        if let Some(st) = ctx.resources.tess_state_mut(id) {
            st.pending = false;
        }
    }
}
