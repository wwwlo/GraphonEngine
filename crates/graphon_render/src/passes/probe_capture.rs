//! `probe_capture` — захват reflection-проб (план «аналог HDRP», Этап 4):
//! шесть граней куб-камеры пробы rolling-слота кадра (probe_capture_slot
//! ставит prepare: бюджет — одна проба за кадр) в слот cube-array кэша.
//!
//! Спайк-решения (по образу planar, зафиксированы в плане этапа):
//! - Пайплайны — forward-шейдинга (те же бакеты, что рисует forward_lit):
//!   дефолтные секции — `forward_lit_pipeline`, SG — `variant.forward`;
//!   нет отдельного probe-варианта кодогена — SG без forward-пайплайна
//!   (deferred-only граф) в пробе рисуется дефолтным PBR (ограничение v1);
//! - Кадр грани — per-face frame-uniform (mirror=Some гасит SSR/GI/туман/
//!   тени/AO — один отскок), световой набор — белая 1×1 вместо экранных
//!   ssao/sao/shadow_vis (probe_fwd_group), солнце без теней;
//! - Кластеры точечных — от главной камеры (паритет planar: неверные
//!   огни в отражении приняты, свой кластер-грид на грань — дорого);
//! - Стекло/частицы в пробу не рисуются (ограничение v1).

use crate::stage::FrameContext;

pub fn run(ctx: &mut FrameContext) {
    let slot = ctx.resources.probe_capture_slot;
    if slot < 0 {
        ctx.note_skip("probes выключены/нет проб");
        return;
    }
    if !matches!(ctx.snapshot.debug_view.scene_view(), crate::debug_view::DebugView::Final) {
        ctx.note_skip("не Final-вид");
        return;
    }
    let mut stamp = ctx.gpu_stamp("probe capture");
    let (geometry, _) = ctx.resources.geometry(0, 0);
    for face in 0..6usize {
        // 1) Захват грани во временный таргет жёсткой правой камерой
        // (переиспользуемые back-cull пайплайны forward-шейдинга).
        {
            let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("probe capture"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &ctx.resources.probe_tmp_view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &ctx.resources.probe_depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                // Один стамп на шесть граней: цена фазы, не пассов.
                timestamp_writes: if face == 0 { stamp.take() } else { None },
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_bind_group(0, &ctx.resources.probe_frame_groups[face], &[]);
            pass.set_bind_group(1, &ctx.resources.probe_fwd_group, &[]);
            // Mesh blend (depth fade, e93b970): дефолтные forward_lit-
            // пайплайны ждут fade-группу на 3 (fs_forward сэмплирует копию
            // prepass-глубины; в пробе она не задана — fade-геометрии в
            // capture-бакетах быть не должно). SG-варианты используют
            // нейтральную VGSF-группу вместо истории основной камеры.
            pass.set_bind_group(3, ctx.resources.fade_group(), &[]);
            // Те же CPU-бакеты, что main-кадр рисует в gbuffer и forward_lit
            // (спайк-решение planar: без перекулла — лишний овердроу принят).
            let draws_a = ctx.resources.graph_draws();
            let draws_b = ctx.resources.forward_graph_draws();
            for gd in draws_a.iter().chain(draws_b.iter()) {
                let gpu = ctx.resources.mesh(crate::mesh::MeshId(gd.mesh));
                let default_section = gd.variant == crate::resources::DEFAULT_PIPELINE_VARIANT;
                let variant = (!default_section).then(|| ctx.resources.surface_variant(gd.variant));
                // SG — forward-вариантом (тот же пайплайн, что forward_lit);
                // его нет (deferred-only граф) — дефолтный PBR (ограничение v1).
                let pipes = variant.and_then(|v| v.forward.as_ref());
                let (pipeline, pipeline_skinned): (&wgpu::RenderPipeline, &wgpu::RenderPipeline) =
                    match pipes {
                        Some(p) => (&p.lit, &p.lit_skinned),
                        None => (
                            &ctx.resources.forward_lit_pipeline,
                            &ctx.resources.forward_lit_skinned_pipeline,
                        ),
                    };
                let tess = (gd.lod == 0)
                    .then(|| ctx.resources.tess_state(crate::mesh::MeshId(gd.mesh)))
                    .flatten();
                match (&gpu.skin_buffer, tess) {
                    (Some(skin), _) => {
                        pass.set_pipeline(pipeline_skinned);
                        pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
                        pass.set_vertex_buffer(1, skin.slice(..));
                        pass.set_index_buffer(
                            gpu.index_buffer.slice(..),
                            wgpu::IndexFormat::Uint32,
                        );
                    }
                    (None, Some(st)) => {
                        pass.set_pipeline(pipeline);
                        let (vb, ib) = if st.stage2_active {
                            (
                                st.vertex_buffer2
                                    .as_ref()
                                    .expect("stage2_active — буферы есть"),
                                st.index_buffer2
                                    .as_ref()
                                    .expect("stage2_active — буферы есть"),
                            )
                        } else {
                            (&st.vertex_buffer, &st.index_buffer)
                        };
                        pass.set_vertex_buffer(0, vb.slice(..));
                        pass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                    }
                    (None, None) => {
                        pass.set_pipeline(pipeline);
                        pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
                        pass.set_index_buffer(
                            gpu.index_buffer.slice(..),
                            wgpu::IndexFormat::Uint32,
                        );
                    }
                }
                let live_sg = !default_section && pipes.is_some();
                if live_sg {
                    pass.set_bind_group(3, ctx.resources.rt.forward_vgsf_group(0, false), &[]);
                    // Capture-safe geometry_sg: planar отключён, а ручная
                    // reflection-нода читает dummy cube + нулевые params —
                    // иначе sampled cube-array конфликтует с записываемой гранью.
                    pass.set_bind_group(
                        2,
                        &ctx.resources.capture_geometry_sg_group,
                        &[gd.byte_offset, gd.params_offset],
                    );
                } else {
                    pass.set_bind_group(3, ctx.resources.fade_group(), &[]);
                    pass.set_bind_group(2, geometry, &[gd.byte_offset]);
                }
                pass.draw_indexed(
                    gd.first_index..gd.first_index + gd.index_count,
                    0,
                    0..gd.count,
                );
            }
        }
        // 2) Flip-x блит временного таргета в грань cube-array: рамка грани
        // WebGPU левосторонняя относительно камеры (см. probe_face_blit).
        let face_view = &ctx.resources.probe_face_views[slot as usize * 6 + face];
        crate::stage::fullscreen_draw(
            ctx.encoder,
            ctx.resources,
            "probe face blit",
            &ctx.resources.probe_blit_pipeline,
            &ctx.resources.probe_blit_group,
            face_view,
            crate::stage::CLEAR_BLACK,
            None,
        );
    }
}
