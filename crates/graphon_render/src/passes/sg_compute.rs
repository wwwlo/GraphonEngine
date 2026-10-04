//! `ssao` (стадия) — стек compute-графов сцены (SG15) или built-in GTAO.
//!
//! Сцена задаёт упорядоченный список .gsg класса Compute: шаг i читает
//! chain[1−p] (вход цепочки, для первого шага — мусор, графы его не читают)
//! и пишет chain[p]; последний шаг пишет сразу rt.ssao — потребители AO
//! (deferred_light, композит mode 3, gi_apply) не меняются. Хотя бы один
//! битый вариант — весь стек заменяется built-in GTAO (без AO света нет).

use std::sync::atomic::{AtomicBool, Ordering};

use crate::stage::FrameContext;

const WORKGROUP: u32 = 8;

static FALLBACK_WARNED: AtomicBool = AtomicBool::new(false);

pub fn run(ctx: &mut FrameContext) {
    if ctx.snapshot.compute_graphs.is_empty() {
        crate::passes::gtao::run(ctx);
        return;
    }
    let Some(steps) = stack_pipelines(ctx) else {
        if !FALLBACK_WARNED.swap(true, Ordering::Relaxed) {
            log::warn!("стек compute-графов: вариант не скомпилировался — built-in GTAO");
        }
        crate::passes::gtao::run(ctx);
        return;
    };
    FALLBACK_WARNED.store(false, Ordering::Relaxed);

    let (w, h) = ctx.target_size;
    let (gw, gh) = (w.div_ceil(WORKGROUP), h.div_ceil(WORKGROUP));
    let last = steps.len() - 1;
    for (i, pipeline) in steps.iter().enumerate() {
        let is_last = i == last;
        ctx.note_pass(format!("sg compute stack {i}"));
        let mut pass = ctx.encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("sg compute stack"),
            timestamp_writes: None,
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, ctx.resources.frame_group_compute(), &[]);
        let offset = crate::resources::sg_params_page_offset(
            crate::resources::MAX_GRAPH_DRAWS
                + crate::resources::SG_POST_PARAM_PAGES
                + i,
        );
        pass.set_bind_group(1, ctx.resources.sg_compute_group(i, is_last), &[offset]);
        pass.dispatch_workgroups(gw, gh, 1);
    }
}

/// Пайплайны живых вариантов стека в порядке снапшота; None — хоть один
/// бит (весь стек атомарно заменяется built-in GTAO).
fn stack_pipelines(ctx: &FrameContext) -> Option<Vec<wgpu::ComputePipeline>> {
    let mut out = Vec::with_capacity(ctx.snapshot.compute_graphs.len());
    for g in &ctx.snapshot.compute_graphs {
        let v = ctx
            .resources
            .surface_variants
            .iter()
            .find(|v| v.uid == g.uid && v.error.is_none())?;
        // Clone (Arc под капотом): encoder мутят при живом векторе.
        out.push(v.compute.as_ref()?.clone());
    }
    Some(out)
}
