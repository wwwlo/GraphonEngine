//! `custom_indirect` — поздний custom-lighting проход поверх готовых
//! экранных GI/SSR текущего кадра (план «GI/SSR-ноды поздним pass»).
//!
//! Стоит между `gi_apply` и `forward_lit`: входы — `rt.gi` (¼-иррадианс),
//! `ssr_delta` (накопленные отражения) и `rt.depth`; выход — `gi_applied`
//! (Load + replace только location 0). Рисуются только deferred surface-
//! графы с экранными нодами (Sample Screen GI / Sample SSR): их ранний
//! gbuffer-вариант — direct-only (ноды = 0, shading model 1), здесь тот же
//! fs_gbuffer пересчитывает граф с настоящими текстурами и ЗАМЕЩАЕТ цвет
//! целиком, поэтому движковой GI/SSR на этих пикселях не учитывается дважды
//! (он затирается, а сам служит источником нод).
//!
//! Глубина read-only LessEqual (как у forward_lit): ранний вариант уже
//! записал точную глубину тем же vs/view_proj — redraw проходит ровно по
//! этим пикселям. Equal не используется: он требует @invariant на vs, а тот
//! меняет кадр на части драйверов (бит-в-бит регрессия остальных сцен).
//! Материал с zwrite=false себя в depth не записал → тест его отбросит,
//! останется ранний direct-only цвет (сознательный фолбэк). gbuffer0/1/2,
//! velocity и mask не пишутся (write_mask пуст у late-пайплайна): TAA/SSR/GI
//! идут по исходному GBuffer. Скип: PathTrace, material-override (gbuffer
//! рисует debug-пайплайном), отсутствие late-бакетов.

use crate::stage::FrameContext;

fn color(view: &wgpu::TextureView) -> Option<wgpu::RenderPassColorAttachment<'_>> {
    Some(wgpu::RenderPassColorAttachment {
        view,
        resolve_target: None,
        ops: wgpu::Operations {
            load: wgpu::LoadOp::Load,
            store: wgpu::StoreOp::Store,
        },
        depth_slice: None,
    })
}

pub fn run(ctx: &mut FrameContext) {
    if ctx.snapshot.debug_view == crate::debug_view::DebugView::PathTrace {
        ctx.note_skip("PathTrace");
        return;
    }
    if matches!(
        ctx.snapshot.debug_view,
        crate::debug_view::DebugView::GiIndirect
            | crate::debug_view::DebugView::GiRaw
            | crate::debug_view::DebugView::GlassProbe
    ) {
        // Эти режимы показывают gi_applied как «вклад GI»/«пробу стекла»:
        // replace-цвет late-материалов там не является таким вкладом —
        // честнее оставить deferred-вид (ранний direct-only + движковой GI).
        ctx.note_skip("debug-вью читает gi_applied как вклад GI");
        return;
    }
    if super::gbuffer::override_mode(ctx.snapshot.debug_view.mode()) {
        ctx.note_skip("material-override: gbuffer рисует debug-пайплайном");
        return;
    }
    let has_late = ctx.resources.graph_draws().iter().any(|gd| {
        gd.variant != crate::resources::DEFAULT_PIPELINE_VARIANT
            && ctx.resources.surface_variant(gd.variant).late.is_some()
    });
    if !has_late {
        ctx.note_skip("нет графов с экранными GI/SSR-нодами");
        return;
    }
    ctx.note_pass("custom indirect");
    let parity = (ctx.frame_index % 2) as u32;
    let rt = &ctx.resources.rt;
    let stamp = ctx.gpu_stamp();
    // MRT-подпись fs_gbuffer обязана совпадать с пайплайном: location 0 —
    // gi_applied (replace), остальные attachment'ы — исходные текстуры
    // кадра с Load (write_mask пуст, они только читаются растеризатором).
    let attachments = [
        color(&rt.gi_applied_mips[0]),
        color(&rt.gbuffer0),
        color(&rt.gbuffer1),
        color(&rt.gbuffer2),
        color(&rt.velocity),
        color(&rt.mask),
    ];
    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("custom indirect"),
        color_attachments: &attachments,
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: &rt.depth,
            depth_ops: None,
            stencil_ops: None,
        }),
        timestamp_writes: stamp,
        occlusion_query_set: None,
        multiview_mask: None,
    });

    pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
    for gd in ctx.resources.graph_draws() {
        if gd.variant == crate::resources::DEFAULT_PIPELINE_VARIANT {
            continue;
        }
        let variant = ctx.resources.surface_variant(gd.variant);
        let Some(late) = variant.late.as_ref() else {
            continue;
        };
        let gpu = ctx.resources.mesh(crate::mesh::MeshId(gd.mesh));
        let tess = (gd.lod == 0)
            .then(|| ctx.resources.tess_state(crate::mesh::MeshId(gd.mesh)))
            .flatten();
        match (&gpu.skin_buffer, tess) {
            (Some(skin), _) => {
                pass.set_pipeline(&late.pipe_skinned);
                pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
                pass.set_vertex_buffer(1, skin.slice(..));
                pass.set_index_buffer(gpu.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
            }
            (None, Some(st)) => {
                pass.set_pipeline(&late.pipe);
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
                pass.set_pipeline(&late.pipe);
                pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
                pass.set_index_buffer(gpu.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
            }
        }
        // Late-лейаут [frame, geometry_sg, fade, sg_screen_indirect]:
        // страница параметров — второй динамический offset, как в gbuffer.
        pass.set_bind_group(
            1,
            ctx.resources.geometry_sg(),
            &[gd.byte_offset, gd.params_offset],
        );
        pass.set_bind_group(2, ctx.resources.fade_group(), &[]);
        pass.set_bind_group(3, ctx.resources.sg_screen_indirect_group(parity), &[]);
        pass.draw_indexed(
            gd.first_index..gd.first_index + gd.index_count,
            0,
            0..gd.count,
        );
    }
}
