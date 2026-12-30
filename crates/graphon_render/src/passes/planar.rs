//! `planar_reflection` — planar reflections (план отражений,
//! Этап 5; Э3 плана снятия ограничений — произвольная ориентация): зеркальный
//! рендер сцены о плоскость normal·p = offset (дефолт normal=(0,1,0) —
//! горизонтальная вода) в долевой таргет (Э2: см. layout::planar_target_size).
//!
//! Спайк-решения (зафиксированы в плане этапа):
//! - Камера: W' = R·W (несобственная) — пайплайны с перевёрнутым cull;
//! - Кулл: CPU-бакеты graph_draws (как gbuffer); indirect-регион Opaque
//!   в сценах с deferred-бакетами пуст — взятие его даёт пустое зеркало;
//! - Солнце без теней при выключенных planar_shadows (frame.shadows.x=0 —
//!   накопленный shadow_vis главной камеры зеркалу недоступен; свои тени
//!   — стадия planar_shadow, Э4);
//! - AO зеркала — белая 1×1 (planar_fwd_group);
//! - Без SSR/GI внутри отражения (флаги зеркального uniform гасятся);
//! - Клип ниже плоскости — oblique near-plane зеркальной проекции
//!   (stage/frame_data.rs::oblique_near_plane; Этап 7: вместо фрагментного
//!   discard в mesh_forward, который Этап 5 ставил как дешёвый заменитель);
//! - Содержимое зеркала (Этап 8): deferred+SG бакеты graph_draws и
//!   непрозрачный forward-путь forward_graph_draws;
//! - Стекло в зеркале (Э6): после opaque — копия таргета (planar_scene,
//!   аналог scene_color) и glass-дро стекольных бакетов, пересортированных
//!   под зеркальную камеру, «зеркально-безопасной» группой (depth зеркала,
//!   feedback-защита Planar-ноды). SG-стекло v1 рисуется дефолтным
//!   glass-пайплайном (паритет фолбэка битого варианта) — граф-специфика
//!   стекла в отражении отдельным этапом, если понадобится.

use crate::stage::FrameContext;

/// A private COPY_SRC packet per explicit capture. Encoding ordered copies
/// into the common scratch bindings avoids queue.write_buffer last-writer-wins.
pub(crate) const SLOT_CLUSTER_OFFSET: u64 = crate::resources::FRAME_UNIFORM_SIZE;
pub(crate) const SLOT_SHADOW_OFFSET: u64 = SLOT_CLUSTER_OFFSET + crate::resources::CLUSTER_BUFFER_SIZE;
pub(crate) const SLOT_UPLOAD_BYTES: u64 = SLOT_SHADOW_OFFSET +
    crate::resources::PLANAR_SHADOW_CASCADES as u64 * crate::resources::UNIFORM_SLOT_BYTES;

pub(super) fn select_capture(ctx: &mut FrameContext, slot: usize) {
    if let Some(src) = &ctx.resources.planar_slot_upload[slot] {
        let r = ctx.resources;
        ctx.encoder.copy_buffer_to_buffer(src, 0, &r.planar_frame_buffer, 0, crate::resources::FRAME_UNIFORM_SIZE);
        if r.planar_clusters_had_lights {
            ctx.encoder.copy_buffer_to_buffer(src, SLOT_CLUSTER_OFFSET, &r.planar_cluster_buffer, 0, crate::resources::CLUSTER_BUFFER_SIZE);
        }
        if r.planar_slot_shadows[slot] != 0 {
            ctx.encoder.copy_buffer_to_buffer(src, SLOT_SHADOW_OFFSET, &r.planar_shadow_vp_buffer, 0,
                crate::resources::PLANAR_SHADOW_CASCADES as u64 * crate::resources::UNIFORM_SLOT_BYTES);
        }
    }
}

pub fn run(ctx: &mut FrameContext) {
    let sizes = ctx.resources.planar_frame_sizes;
    let Some(first) = sizes.iter().position(Option::is_some) else {
        ctx.note_skip("no valid planar capture");
        return;
    };
    if ctx.resources.planar_clear_clusters {
        ctx.encoder.clear_buffer(&ctx.resources.planar_cluster_buffer, 0, None);
    }
    for (slot, size) in sizes.iter().enumerate() {
        if size.is_none() { continue; }
        select_capture(ctx, slot);
        if slot != first && ctx.resources.planar_slot_shadows[slot] != 0 {
            super::planar_shadow::capture_shadows(ctx, slot);
        }
        crate::stage::planar_cull::dispatch(ctx, slot);
        capture(ctx, slot);
    }
}

fn capture(ctx: &mut FrameContext, slot: usize) {
    let stamp = if slot == 0 { ctx.gpu_stamp("planar reflection") } else { ctx.gpu_stamp(format!("planar reflection {slot}")) };
    let r = ctx.resources;
    let target = r.planar_target(slot);
    let culled = r.planar_cull.as_ref().and_then(|gpu| gpu.slot(slot));
    {
        let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("planar reflection"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                // Attachment — строго single-mip вью [0]: базовое вью несёт
                // всю мип-цепочку (сэмплинг с LOD по шероховатости, Э5).
                view: &target.mips[0],
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: target.depth,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: stamp,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_bind_group(0, &ctx.resources.planar_frame_group, &[]);
        pass.set_bind_group(1, &ctx.resources.planar_fwd_group, &[]);
        // Содержимое зеркала (доработка отражений, Этап 8) — объединение того,
        // что main-кадр рисует в gbuffer и forward_lit:
        //   graph_draws() — дефолтные deferred-бакеты (mesh_forward) + SG
        //     surface-варианты (их gbuffer-пайплайны пишут MRT — в зеркале
        //     рисуем вариантными fs_forward-пайплайнами planar, ленивая сборка
        //     ensure_planar_pipes);
        //   forward_graph_draws() — непрозрачный forward-путь (render_path=
        //     Forward) дефолтными и SG-вариантными пайплайнами.
        // SG-дро биндит planar_geometry_sg_group: тот же лейаут, но нулевые
        // PlanarParams и белая 1×1 — нода «Планарное отражение» в шейдере,
        // рисующем В зеркало, даёт 0 (физически: нет рекурсии), а не сэмпл
        // таргета пасса (иначе валидация wgpu: attachment + sampled разом).
        let (geometry, _) = ctx.resources.geometry(0, 0);
        if let Some(base) = &ctx.resources.probe_base {
            base.draw(&mut pass, ctx.resources, ctx.snapshot, Some(slot));
        }
        let draws_a = ctx.resources.graph_draws();
        let draws_b = ctx.resources.forward_graph_draws();
        for (i, gd) in draws_a.iter().chain(draws_b.iter()).enumerate() {
            let gpu = ctx.resources.mesh(crate::mesh::MeshId(gd.mesh));
            let default_section = gd.pbr_cull().is_some();
            let variant = (!default_section).then(|| ctx.resources.surface_variant(gd.variant));
            let sg_ok = variant
                .map(|v| v.error.is_none() && v.planar.is_some())
                .unwrap_or(false);
            let (pipeline, pipeline_skinned): (&wgpu::RenderPipeline, &wgpu::RenderPipeline) =
                match variant.and_then(|v| v.planar.as_ref()).filter(|_| sg_ok) {
                    Some(p) => (&p.lit, &p.lit_skinned),
                    // Дефолтный секционный бакет и фолбэк битого/raw-варианта:
                    // дефолтный материал зеркала (паритет main-путей).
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
                    pass.set_index_buffer(gpu.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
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
                    pass.set_index_buffer(gpu.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
                }
            }
            if let Some((cull, commands)) = culled {
                let j = commands.graph_start + i;
                if sg_ok {
                    pass.set_bind_group(2, &cull.sg, &[commands.offset(j), gd.params_offset]);
                } else {
                    pass.set_bind_group(2, &cull.stock, &[commands.offset(j)]);
                }
                commands.draw(&mut pass, j);
            } else {
                if sg_ok {
                    pass.set_bind_group(2, &r.planar_geometry_sg_group, &[gd.byte_offset, gd.params_offset]);
                } else {
                    pass.set_bind_group(2, geometry, &[gd.byte_offset]);
                }
                pass.draw_indexed(gd.first_index..gd.first_index + gd.index_count, 0, 0..gd.count);
            }
        }
    }

    // Э6: стекло в зеркале. Копия таргета — scene_color/gi_applied зеркала
    // (стекло преломляет/отражает уже нарисованную отражённую сцену);
    // общий mip_blit — та же линейная выборка, размеры равны.
    let glass = if slot == 0 { r.planar_glass_draws() } else { &r.planar_slot_glass[slot] };
    if glass.is_empty() {
        return;
    }
    ctx.note_pass("planar glass");
    {
        let mut copy = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("planar scene copy"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target.scene_view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        copy.set_pipeline(&ctx.resources.planar_mip_blit_pipeline);
        copy.set_bind_group(0, ctx.resources.frame_group(), &[]);
        copy.set_bind_group(1, target.copy_group, &[]);
        copy.draw(0..3, 0..1);
    }
    // Glass-дро в таргет зеркала (Load — поверх opaque). «Зеркально-
    // безопасная» группа: scene_color/gi_applied = копия зеркала, depth =
    // глубина зеркала (пробы маршат по ней), PlanarParams нулевые (нода
    // в шейдере, рисующем В зеркало, даёт 0). SG-стекло v1 — дефолтным
    // glass-пайплайном (паритет фолбэка битого варианта).
    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("planar glass"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &target.mips[0],
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            },
            depth_slice: None,
        })],
        // Глубина зеркала read-only: пайплайн стекла пишет её выключенным
        // depth_write, пробам — VIEW-usage (паритет основного пасса).
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: target.depth,
            depth_ops: None,
            stencil_ops: None,
        }),
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(&ctx.resources.planar_glass_pipeline);
    pass.set_bind_group(0, &ctx.resources.planar_frame_group, &[]);
    for (i, &gd) in glass.iter().enumerate() {
        let gpu = ctx.resources.mesh(crate::mesh::MeshId(gd.mesh));
        let tess = (gd.lod == 0)
            .then(|| ctx.resources.tess_state(crate::mesh::MeshId(gd.mesh)))
            .flatten();
        match tess {
            Some(st) => {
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
            None => {
                pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
                pass.set_index_buffer(gpu.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
            }
        }
        if let Some((_, commands)) = culled {
            let j = commands.glass_start + i;
            pass.set_bind_group(1, &commands.glass, &[commands.offset(j)]);
            commands.draw(&mut pass, j);
        } else {
            pass.set_bind_group(1, target.glass_group, &[gd.byte_offset]);
            pass.draw_indexed(gd.first_index..gd.first_index + gd.index_count, 0, 0..gd.count);
        }
    }
}
