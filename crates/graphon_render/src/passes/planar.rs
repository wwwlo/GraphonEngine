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
//! - SG/forward_path-материалы в отражении не рисуются (v1).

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
    // Кулл: CPU-бакеты graph_draws (те же, что у gbuffer) — indirect-регион
    // Opaque в этой сцене пуст (deferred-инстансы идут бакетами; indirect-
    // списки живут в других сценах). SG/forward_path-бакеты пропускаем
    // (v1): их вариантные gbuffer-пайплайны пишут MRT, а зеркалу нужен
    // одиночный RGBA16F. Вода (SG) в собственном зеркале не рисуется —
    // клип <= плоскости всё равно резал бы её.
    let (geometry, _) = ctx.resources.geometry(0, 0);
    for gd in ctx.resources.graph_draws() {
        if gd.variant != crate::resources::DEFAULT_PIPELINE_VARIANT {
            continue;
        }
        let gpu = ctx.resources.mesh(crate::mesh::MeshId(gd.mesh));
        let tess = (gd.lod == 0)
            .then(|| ctx.resources.tess_state(crate::mesh::MeshId(gd.mesh)))
            .flatten();
        match (&gpu.skin_buffer, tess) {
            (Some(skin), _) => {
                pass.set_pipeline(&ctx.resources.planar_lit_skinned_pipeline);
                pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
                pass.set_vertex_buffer(1, skin.slice(..));
                pass.set_index_buffer(gpu.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
            }
            (None, Some(st)) => {
                pass.set_pipeline(&ctx.resources.planar_lit_pipeline);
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
                pass.set_pipeline(&ctx.resources.planar_lit_pipeline);
                pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
                pass.set_index_buffer(gpu.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
            }
        }
        pass.set_bind_group(2, geometry, &[gd.byte_offset]);
        pass.draw_indexed(gd.first_index..gd.first_index + gd.index_count, 0, 0..gd.count);
    }
}
