//! `ssao` (стадия) — стек compute-графов сцены (SG15) или built-in GTAO.
//!
//! Сцена задаёт упорядоченный список .gsg класса Compute: шаг i читает
//! chain[1−p] (вход цепочки, для первого шага — мусор, графы его не читают)
//! и пишет chain[p]; последний шаг пишет сразу rt.ssao — потребители AO
//! (deferred_light, композит mode 3, gi_apply) не меняются. Хотя бы один
//! битый вариант — весь стек заменяется built-in GTAO (без AO света нет).
//! SG21d: свободные compute-графы (snapshot.free_compute) вытесняют
//! шаблонный стек целиком — те же цепочка и dispatch, свои ресурсы/entry.

use std::sync::atomic::{AtomicBool, Ordering};

use crate::stage::{ComputeEncoder, FrameContext};

const WORKGROUP: u32 = 8;

static FALLBACK_WARNED: AtomicBool = AtomicBool::new(false);

/// Стадия `ssao` целиком переиспользуется compute-сегментом native async
/// пути: единственное отличие — тип энкодера (`ComputeEncoder`).
pub fn run<E: ComputeEncoder>(ctx: &mut FrameContext<'_, E>) {
    // Свободный стек (SG21d): пайплайны собраны ensure_free_compute; битый
    // шаг там выпадает весь (пустой вектор = откат ниже).
    if !ctx.snapshot.free_compute.is_empty() {
        let steps: Vec<wgpu::ComputePipeline> = ctx
            .resources
            .sg_free_compute
            .iter()
            .map(|p| p.pipeline.clone())
            .collect();
        if steps.len() == ctx.snapshot.free_compute.len() {
            // Custom compute can overwrite the cached neutral AO output.
            ctx.resources
                .rt
                .ssao_neutralized
                .store(false, Ordering::Relaxed);
            let (w, h) = ctx.target_size;
            for (i, pipeline) in steps.iter().enumerate() {
                let (group1, wg) = {
                    let p = &ctx.resources.sg_free_compute[i];
                    (p.group1.clone(), p.workgroup)
                };
                let (gw, gh) = (w.div_ceil(wg[0].max(1)), h.div_ceil(wg[1].max(1)));
                let stamp = ctx.gpu_stamp_compute(format!("sg free compute {i}"));
                let mut pass = ctx
                    .encoder
                    .begin_compute_pass(&wgpu::ComputePassDescriptor {
                        label: Some("sg free compute stack"),
                        timestamp_writes: stamp,
                    });
                pass.set_pipeline(pipeline);
                pass.set_bind_group(0, ctx.resources.frame_group_compute(), &[]);
                pass.set_bind_group(1, &group1, &[]);
                pass.dispatch_workgroups(gw, gh, 1);
            }
            return;
        }
    }
    if ctx.snapshot.compute_graphs.is_empty() {
        crate::passes::gtao::run(ctx);
        return;
    }
    let Some(steps) = stack_pipelines(ctx) else {
        if !FALLBACK_WARNED.swap(true, Ordering::Relaxed) {
            log::warn!("стек compute-графов: нет подходящего варианта или превышен лимит страниц — built-in GTAO");
        }
        crate::passes::gtao::run(ctx);
        return;
    };
    FALLBACK_WARNED.store(false, Ordering::Relaxed);
    ctx.resources
        .rt
        .ssao_neutralized
        .store(false, Ordering::Relaxed);

    let (w, h) = ctx.target_size;
    let (gw, gh) = (w.div_ceil(WORKGROUP), h.div_ceil(WORKGROUP));
    let last = steps.len() - 1;
    for (i, pipeline) in steps.iter().enumerate() {
        let is_last = i == last;
        let stamp = ctx.gpu_stamp_compute(format!("sg compute stack {i}"));
        let mut pass = ctx
            .encoder
            .begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("sg compute stack"),
                timestamp_writes: stamp,
            });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, ctx.resources.frame_group_compute(), &[]);
        let offset = crate::resources::sg_params_page_offset(
            crate::resources::MAX_GRAPH_DRAWS + crate::resources::SG_POST_PARAM_PAGES + i,
        );
        pass.set_bind_group(1, ctx.resources.sg_compute_group(i, is_last), &[offset]);
        pass.dispatch_workgroups(gw, gh, 1);
    }
}

/// Пайплайны живых вариантов стека в порядке снапшота; None — хоть один
/// бит (весь стек атомарно заменяется built-in GTAO).
fn stack_pipelines<E>(ctx: &FrameContext<'_, E>) -> Option<Vec<wgpu::ComputePipeline>> {
    checked_stack(&ctx.snapshot.compute_graphs, |g| {
        let v = ctx
            .resources
            .surface_variants
            .iter()
            .find(|v| v.uid == g.uid && v.error.is_none())?;
        v.compute.clone()
    })
}

/// The public render snapshot is not restricted to editor-generated stacks.
/// Reject an oversized chain *before* resolving any part of it: page N is
/// reserved for Sky, not a ninth compute step.
fn checked_stack<G, P>(graphs: &[G], resolve: impl FnMut(&G) -> Option<P>) -> Option<Vec<P>> {
    if graphs.len() > crate::resources::MAX_SG_COMPUTE_STACK {
        return None;
    }
    graphs.iter().map(resolve).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn oversized_stack_falls_back_without_resolving_foreign_pages() {
        let max = crate::resources::MAX_SG_COMPUTE_STACK;
        let graphs: Vec<_> = (0..=max).collect();
        assert_eq!(
            checked_stack(&graphs[..max], |&id| Some(id)).unwrap(),
            graphs[..max]
        );
        assert!(checked_stack::<_, usize>(&graphs, |_| panic!("foreign page")).is_none());
    }
}
