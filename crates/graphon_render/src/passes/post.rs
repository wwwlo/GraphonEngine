//! `post_composite`, `cas_sharpen` — пост-обработка.
//!
//! Композит (урок Flax): exposure + ACES-fit тонмаппинг + виньетка одним
//! фуллскрин-блитом в промежуточный sRGB-таргет; он же выводит debug views.
//! CAS — фаза 3.

use crate::stage::{fullscreen_draw, FrameContext, CLEAR_BLACK};

/// Цепочка пост-графов (SG4): каждый — fullscreen-пасс над HDR-цветом.
/// Источник первого — выход TAA этого кадра (то, что читает композит),
/// промежуточные шаги идут ping-pong post_a ⇄ post_b; последний пишет
/// ВЫХОД TAA напрямую (композит ниже не меняется). Одиночный граф идёт в
/// post_a и возвращается блитом: читать и писать одну текстуру в пассе
/// нельзя.
pub fn run_shader_post(ctx: &mut FrameContext) {
    // Варианты пост-графов в порядке снапшота (скомпилированы в prepare).
    let chain: Vec<(usize, usize)> = ctx
        .snapshot
        .post_graphs
        .iter()
        .enumerate()
        .filter_map(|(i, g)| {
            ctx.resources
                .surface_variants
                .iter()
                .position(|v| v.uid == g.uid && v.error.is_none() && v.post.is_some())
                .map(|vi| (i, vi))
        })
        .collect();
    if chain.is_empty() {
        ctx.note_skip("цепочка пост-графов пуста");
        return;
    }
    let parity = (ctx.frame_index % 2) as u32;

    for (i, (gi, vi)) in chain.iter().enumerate() {
        // Источник: первый граф читает выход TAA по паритету (группы 0/1),
        // дальше — чужой выход ping-pong (2 = post_a, 3 = post_b).
        let group_idx = if i == 0 {
            if parity.is_multiple_of(2) {
                0
            } else {
                1
            }
        } else if (i - 1) % 2 == 0 {
            2
        } else {
            3
        };
        // Приёмник: одиночный граф — через post_a (readback-блит), последний
        // в цепочке пишет выход TAA прямо, промежуточные — ping-pong.
        let last = i + 1 == chain.len();
        let readback = last && chain.len() == 1;
        // Стамп до заимствований ресурсов: dst_view/pipeline держат &ctx.
        let stamp = ctx.gpu_stamp(format!("shader post {i}"));
        let taa_out = ctx.resources.taa_out_view(parity);
        let dst_view = if !last {
            if i % 2 == 0 {
                &ctx.resources.rt.post_a
            } else {
                &ctx.resources.rt.post_b
            }
        } else if readback {
            &ctx.resources.rt.post_a
        } else {
            taa_out
        };

        let variant = ctx.resources.surface_variant(*vi);
        let pipeline = variant.post.as_ref().expect("post-вариант без пайплайна");
        let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("shader post"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: dst_view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            timestamp_writes: stamp,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
        // SG8: страница параметров этого пост-графа — после слотов
        // surface/glass (индекс в снапшоте, а не в цепочке: ошибочные
        // варианты цепочку пропускают, страницы всё равно заняты).
        pass.set_bind_group(
            1,
            ctx.resources.post_group(group_idx),
            &[crate::resources::sg_params_page_offset(
                crate::resources::MAX_GRAPH_DRAWS + gi,
            )],
        );
        pass.draw(0..3, 0..1);
        drop(pass);

        if readback {
            // post_a → выход TAA штатным блитом (bgl_blit: src+сэмплер).
            let stamp = ctx.gpu_stamp("shader post readback");
            let taa_out = ctx.resources.taa_out_view(parity);
            fullscreen_draw(
                ctx.encoder,
                &ctx.resources,
                "shader post readback",
                &ctx.resources.post_blit_pipeline,
                ctx.resources.post_blit_group(),
                taa_out,
                CLEAR_BLACK,
                stamp,
            );
        }
    }
}

/// Один композитный пасс: exposure + ACES + виньетка + пульс аномалий
/// (Material Mask) / debug views. Источник HDR — выход TAA текущего паритета.
pub fn run_composite(ctx: &mut FrameContext) {
    if ctx.snapshot.debug_view.transparency_producers().is_some() {
        let rt = &ctx.resources.rt;
        if rt.transparency_debug.is_none() {
            crate::resources::transparency_debug::unavailable(ctx.encoder, &rt.intermediate);
        }
        // The producer has already captured the selected output into intermediate.
        return;
    }
    if ctx.snapshot.debug_view.is_vgsf() {
        let stamp = ctx.gpu_stamp("shadow VGSF debug");
        if let Some(denoiser) = &ctx.resources.rt.shadow_denoiser {
            denoiser.draw_debug(
                ctx.encoder,
                ctx.resources.frame_group(),
                &ctx.resources.rt.intermediate,
                stamp,
            );
        } else {
            // No current history: never show a stale shadow image.
            let _pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("VGSF debug unavailable"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &ctx.resources.rt.intermediate,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                timestamp_writes: stamp,
                ..Default::default()
            });
        }
        return;
    }
    let parity = (ctx.frame_index % 2) as u32;
    let stamp = ctx.gpu_stamp("post composite");
    fullscreen_draw(
        ctx.encoder,
        &ctx.resources,
        "post composite",
        &ctx.resources.composite_pipeline,
        ctx.resources.composite_group(parity),
        &ctx.resources.rt.intermediate,
        CLEAR_BLACK,
        stamp,
    );
}

/// Contrast Adaptive Sharpening (AMD CAS, Flax): intermediate → sharpened.
/// При выключенном CAS strength=0 в uniform — passthrough. SMAA включён —
/// читает smaa_output вместо intermediate (второй вариант CAS-группы).
pub fn run_cas(ctx: &mut FrameContext) {
    if ctx.snapshot.debug_view.transparency_producers().is_some() && ctx.resources.rt.transparency_debug.is_none() {
        // Even explicitly skipping post_composite must not leak the previous frame.
        crate::resources::transparency_debug::unavailable(ctx.encoder, &ctx.resources.rt.sharpened);
        return;
    }
    let stamp = ctx.gpu_stamp("cas sharpen");
    let smaa_on = ctx.snapshot.post.smaa_threshold != 0.0 && ctx.snapshot.debug_view.transparency_producers().is_none();
    fullscreen_draw(
        ctx.encoder,
        &ctx.resources,
        "cas sharpen",
        &ctx.resources.cas_pipeline,
        ctx.resources.cas_group_for(smaa_on),
        &ctx.resources.rt.sharpened,
        CLEAR_BLACK,
        stamp,
    );
}
