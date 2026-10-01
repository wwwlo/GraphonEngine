//! `post_composite`, `cas_sharpen` — пост-обработка.
//!
//! Композит (урок Flax): exposure + ACES-fit тонмаппинг + виньетка одним
//! фуллскрин-блитом в промежуточный sRGB-таргет; он же выводит debug views.
//! CAS — фаза 3.

use crate::stage::FrameContext;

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
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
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
            let mut blit = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("shader post readback"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: taa_out,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            blit.set_pipeline(&ctx.resources.post_blit_pipeline);
            blit.set_bind_group(0, ctx.resources.frame_group(), &[]);
            blit.set_bind_group(1, ctx.resources.post_blit_group(), &[]);
            blit.draw(0..3, 0..1);
        }
    }
}

/// Один композитный пасс: exposure + ACES + виньетка + пульс аномалий
/// (Material Mask) / debug views. Источник HDR — выход TAA текущего паритета.
pub fn run_composite(ctx: &mut FrameContext) {
    let parity = (ctx.frame_index % 2) as u32;
    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("post composite"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &ctx.resources.rt.intermediate,
            resolve_target: None,
            ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
            depth_slice: None,
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });

    pass.set_pipeline(&ctx.resources.composite_pipeline);
    pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
    pass.set_bind_group(1, ctx.resources.composite_group(parity), &[]);
    pass.draw(0..3, 0..1);
}

/// Contrast Adaptive Sharpening (AMD CAS, Flax): intermediate → sharpened.
/// При выключенном CAS strength=0 в uniform — passthrough.
pub fn run_cas(ctx: &mut FrameContext) {
    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("cas sharpen"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &ctx.resources.rt.sharpened,
            resolve_target: None,
            ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
            depth_slice: None,
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });

    pass.set_pipeline(&ctx.resources.cas_pipeline);
    pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
    pass.set_bind_group(1, ctx.resources.cas_group(), &[]);
    pass.draw(0..3, 0..1);
}
