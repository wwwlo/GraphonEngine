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
    if !matches!(
        ctx.snapshot.debug_view.scene_view(),
        crate::debug_view::DebugView::Final
    ) {
        ctx.note_skip("не Final-вид");
        return;
    }
    let mut stamp = ctx.gpu_stamp("probe capture");
    let (geometry, _) = ctx.resources.geometry(0, 0);
    for face in 0..6usize {
        // Depth-writing offscreen forward: reflected winding matches this face projection.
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
            pass.set_pipeline(&ctx.resources.probe_sky_pipeline);
            pass.set_bind_group(1, ctx.resources.sky_group(), &[]);
            pass.draw(0..3, 0..1);
            pass.set_bind_group(1, &ctx.resources.probe_fwd_group, &[]);
            // Non-sectioned PBR lives in viewport-culled GPU regions rather
            // than graph_draws. The capture list is camera-independent.
            if let Some(base) = &ctx.resources.probe_base {
                for (mesh, variant, indices) in &base.draws {
                    let cull =
                        crate::resources::stock_pbr_cull(*variant).expect("stock capture bucket");
                    let reverse = !crate::resources::stock_pbr_mirrored(*variant);
                    let gpu = ctx.resources.mesh(*mesh);
                    let Some((first, count)) =
                        ctx.snapshot.meshes.asset(*mesh).lod_absolute_range(0)
                    else {
                        continue;
                    };
                    if let Some(skin) = &gpu.skin_buffer {
                        pass.set_pipeline(
                            ctx.resources
                                .planar_lit_skinned_pipeline
                                .select(cull, reverse),
                        );
                        pass.set_vertex_buffer(1, skin.slice(..));
                    } else {
                        pass.set_pipeline(ctx.resources.planar_lit_pipeline.select(cull, reverse));
                    }
                    pass.set_bind_group(2, &base.group, &[0]);
                    pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
                    pass.set_index_buffer(gpu.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
                    pass.draw_indexed(first..first + count, 0, indices.clone());
                }
            }
            // Те же CPU-бакеты, что main-кадр рисует в gbuffer и forward_lit
            // (спайк-решение planar: без перекулла — лишний овердроу принят).
            let draws_a = ctx.resources.graph_draws();
            let draws_b = ctx.resources.forward_graph_draws();
            for gd in draws_a.iter().chain(draws_b.iter()) {
                if gd.probe_base && ctx.resources.probe_base.is_some() {
                    continue;
                }
                let gpu = ctx.resources.mesh(crate::mesh::MeshId(gd.mesh));
                let default_section = gd.pbr_cull().is_some();
                let variant = (!default_section).then(|| ctx.resources.surface_variant(gd.variant));
                // An unsupported graph falls back to the default PBR capture pipeline.
                let pipes = variant.and_then(|v| v.planar.as_ref());
                let (pipeline, pipeline_skinned): (&wgpu::RenderPipeline, &wgpu::RenderPipeline) =
                    match pipes {
                        Some(p) => (&p.lit, &p.lit_skinned),
                        None => ctx.resources.planar_lit_pipeline.draw_pair(
                            &ctx.resources.planar_lit_skinned_pipeline,
                            gd,
                            true,
                            gpu.skin_buffer.is_some(),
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
                    // Capture-safe geometry_sg: planar отключён, а ручная
                    // reflection-нода читает dummy cube + нулевые params —
                    // иначе sampled cube-array конфликтует с записываемой гранью.
                    pass.set_bind_group(
                        2,
                        &ctx.resources.capture_geometry_sg_group,
                        &[gd.byte_offset, gd.params_offset],
                    );
                } else {
                    pass.set_bind_group(2, geometry, &[gd.byte_offset]);
                }
                pass.draw_indexed(
                    gd.first_index..gd.first_index + gd.index_count,
                    0,
                    0..gd.count,
                );
            }
        }
        // The projection already has the correct WebGPU cube orientation.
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
    ctx.side_effects.captured_probe = Some((slot as usize, ctx.resources.sky_plan.probe_key));
}
