//! `planar_reflection` — planar reflections для воды (план отражений,
//! Этап 5): зеркальный рендер сцены о горизонтальную плоскость y=plane_h
//! в фиксированный half-QHD таргет (960×540, RGBA16F).
//!
//! Спайк-решения (зафиксированы в плане этапа):
//! - Камера: W' = R·W (несобственная) — пайплайны с перевёрнутым cull;
//! - Кулл: CPU-бакеты graph_draws (как gbuffer); indirect-регион Opaque
//!   в сценах с deferred-бакетами пуст — взятие его даёт пустое зеркало;
//! - Солнце без теней (frame.shadows.x=0 зеркального uniform — накопленный
//!   shadow_vis главной камеры зеркалу недоступен);
//! - AO зеркала — белая 1×1 (planar_fwd_group);
//! - Без SSR/GI внутри отражения (флаги зеркального uniform гасятся);
//! - Клип ниже плоскости — oblique near-plane зеркальной проекции
//!   (stage/frame_data.rs::oblique_near_plane; Этап 7: вместо фрагментного
//!   discard в mesh_forward, который Этап 5 ставил как дешёвый заменитель);
//! - Содержимое зеркала (Этап 8): deferred+SG бакеты graph_draws и
//!   непрозрачный forward-путь forward_graph_draws; стекло/транспаренты
//!   (forward_transparent) не рисуются — им нужен scene_color кадра и
//!   запрещена рекурсия отражения.

use crate::stage::FrameContext;

pub fn run(ctx: &mut FrameContext) {
    if !ctx.snapshot.planar.enabled {
        ctx.note_skip("planar выключен");
        return;
    }
    if !matches!(
        ctx.snapshot.debug_view,
        crate::debug_view::DebugView::Final | crate::debug_view::DebugView::PlanarReflection
    ) {
        ctx.note_skip("не Final-вид");
        return;
    }
    ctx.note_pass("planar reflection");
    let stamp = ctx.gpu_stamp();
    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("planar reflection"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &ctx.resources.planar_reflect_view,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                store: wgpu::StoreOp::Store,
            },
            depth_slice: None,
        })],
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: &ctx.resources.planar_reflect_depth,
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
    // Стекло/транспаренты (пасс forward_transparent) намеренно не рисуются:
    // стеклянные шейдеры сэмплят scene_color и воду — в зеркале нет ни
    // копии кадра, ни рекурсии отражения (плюс feedback planar_reflect_tex).
    // SG-дро биндит planar_geometry_sg_group: тот же лейаут, но нулевые
    // PlanarParams и белая 1×1 — нода «Планарное отражение» в шейдере,
    // рисующем В зеркало, даёт 0 (физически: нет рекурсии), а не сэмпл
    // таргета пасса (иначе валидация wgpu: attachment + sampled разом).
    let (geometry, _) = ctx.resources.geometry(0, 0);
    let draws_a = ctx.resources.graph_draws();
    let draws_b = ctx.resources.forward_graph_draws();
    for gd in draws_a.iter().chain(draws_b.iter()) {
        let default_section = gd.variant == crate::resources::DEFAULT_PIPELINE_VARIANT;
        let variant = (!default_section).then(|| ctx.resources.surface_variant(gd.variant));
        let sg_ok = variant
            .map(|v| v.error.is_none() && v.planar.is_some())
            .unwrap_or(false);
        let (pipeline, pipeline_skinned): (&wgpu::RenderPipeline, &wgpu::RenderPipeline) =
            match variant.and_then(|v| v.planar.as_ref()).filter(|_| sg_ok) {
                Some(p) => (&p.lit, &p.lit_skinned),
                // Дефолтный секционный бакет и фолбэк битого/raw-варианта:
                // дефолтный материал зеркала (паритет main-путей).
                None => (
                    &ctx.resources.planar_lit_pipeline,
                    &ctx.resources.planar_lit_skinned_pipeline,
                ),
            };
        let gpu = ctx.resources.mesh(crate::mesh::MeshId(gd.mesh));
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
                        st.vertex_buffer2.as_ref().expect("stage2_active — буферы есть"),
                        st.index_buffer2.as_ref().expect("stage2_active — буферы есть"),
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
        if sg_ok {
            pass.set_bind_group(
                2,
                &ctx.resources.planar_geometry_sg_group,
                &[gd.byte_offset, gd.params_offset],
            );
        } else {
            pass.set_bind_group(2, geometry, &[gd.byte_offset]);
        }
        pass.draw_indexed(gd.first_index..gd.first_index + gd.index_count, 0, 0..gd.count);
    }
}
