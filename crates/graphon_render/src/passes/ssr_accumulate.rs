//! `ssr_accumulate` — темпоральный накопитель SSR (план «аналог HDRP»,
//! Этап 3): отдельная история от финального TAA — шум стохастического
//! SSR сходится без цветового клампа 3×3 (кламп TAA режет валидную
//! историю на грубом отражении). Накапливается ТОЛЬКО дельта отражения
//! (reflect − light_buffer): накопление полного кадра давало второй,
//! более слабый TAA без дисокклюзионной валидации — шлейфы на небе и
//! силуэтах при движении камеры (баг 2026-11-24). Дельта на небе ≡ 0
//! (SSR passthrough) — небесная репроекция не нужна; сцену фильтрует
//! финальный TAA. Репроекция дельты по velocity (идиома fs_taa); blend
//! α с speed rejection и NaN-guard'ом (паритет HDRP SSR_ACCUMULATE).
//! Режим «копия» (params.x: сброс истории / выключенный накопитель /
//! выключенный SSR) пишет дельту кадра и reflect неизменным — A/B
//! GRAPHON_SSR_TEMPORAL=0 бит-в-бит прежняя картинка.
//! Два таргета: location 0 — дельта (ping-pong ssr_delta_a/b, история
//! следующего кадра), location 1 — композит scene + дельта
//! (ssr_hist_a/b — его читают gi_apply/gi_trace и дебаг-вью 48).

use crate::stage::{FrameContext, CLEAR_BLACK};

pub fn run(ctx: &mut FrameContext) {
    let parity = (ctx.frame_index % 2) as u32;
    ctx.note_pass("ssr accumulate");
    let delta_out = ctx.resources.ssr_acc_delta_out_view(parity);
    let color_out = ctx.resources.ssr_acc_out_view(parity);
    let stamp = ctx.gpu_stamp();
    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("ssr accumulate"),
        color_attachments: &[
            Some(wgpu::RenderPassColorAttachment {
                view: delta_out,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: CLEAR_BLACK,
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            }),
            Some(wgpu::RenderPassColorAttachment {
                view: color_out,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: CLEAR_BLACK,
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            }),
        ],
        depth_stencil_attachment: None,
        timestamp_writes: stamp,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(&ctx.resources.ssr_acc_pipeline);
    pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
    pass.set_bind_group(1, ctx.resources.ssr_acc_group(parity), &[]);
    pass.draw(0..3, 0..1);
}
