//! `debug_overdraw` — overdraw-хитмапы (этап 34e, режимы 32/33).
//!
//! Приём Unity/Unigine: те же indirect-дро, что у gbuffer/forward-пассов,
//! но с аддитивным блендингом (One/One) и без depth test — каждый
//! растровый слой добавляет 1/32 в LightBuffer (R16F блендится честно).
//! Композит прогоняет счёт через jet-шкалу (false_color_ramp). Opaque
//! рисует Opaque-списки кулла, transparent — Transparent-списки (все
//! слои, как quad-overdraw у UE).

use crate::debug_view::DebugView;
use crate::resources::CullRegion;
use crate::stage::{FrameContext, CLEAR_BLACK};

pub fn run(ctx: &mut FrameContext) {
    if !matches!(
        ctx.snapshot.debug_view,
        DebugView::OverdrawOpaque | DebugView::OverdrawTransparent
    ) {
        ctx.note_skip("режим не Overdraw");
        return;
    }
    let stamp = ctx.gpu_stamp("debug overdraw");
    let (region, opaque_pipeline, skinned_pipeline) = match ctx.snapshot.debug_view {
        DebugView::OverdrawOpaque => (
            CullRegion::Opaque,
            &ctx.resources.debug_overdraw_pipeline,
            &ctx.resources.debug_overdraw_skinned_pipeline,
        ),
        DebugView::OverdrawTransparent => (
            CullRegion::Transparent,
            &ctx.resources.debug_overdraw_pipeline,
            &ctx.resources.debug_overdraw_skinned_pipeline,
        ),
        _ => unreachable!("проверено гейтом выше"),
    };

    let rt = &ctx.resources.rt;
    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("debug overdraw"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &rt.light_buffer,
            resolve_target: None,
            ops: wgpu::Operations {
                load: CLEAR_BLACK,
                store: wgpu::StoreOp::Store,
            },
            depth_slice: None,
        })],
        depth_stencil_attachment: None,
        timestamp_writes: stamp,
        occlusion_query_set: None,
        multiview_mask: None,
    });

    pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
    // Непрозрачный forward (Э3 v2) считается в обоих режимах — иначе
    // forward-объекты невидимы в хитмапе. Гейт has_forward: без forward-
    // инстансов списки региона пусты, второй проход цикла не нужен.
    let regions = [region, CullRegion::Forward];
    for region in &regions[..if ctx.snapshot.has_forward { 2 } else { 1 }] {
        for m in 0..ctx.snapshot.meshes.len() {
            let gpu = ctx.resources.mesh(crate::mesh::MeshId(m as u32));
            let tess = ctx.resources.tess_state(crate::mesh::MeshId(m as u32));
            let (geometry, _) = ctx.resources.geometry(m, 0);
            let skinned = match &gpu.skin_buffer {
                Some(skin) => {
                    pass.set_pipeline(skinned_pipeline);
                    pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
                    pass.set_vertex_buffer(1, skin.slice(..));
                    true
                }
                None => {
                    pass.set_pipeline(opaque_pipeline);
                    false
                }
            };
            // Слоты (меш, уровень) (49d) — те же списки, что у gbuffer/forward.
            // Тесс-меш: уровень 0 — тесселированные буферы (аргументы уже
            // тессельные), уровни 1.. — базовые уровни в базовых буферах.
            let lod_count = ctx
                .snapshot
                .meshes
                .asset(crate::mesh::MeshId(m as u32))
                .lod_count();
            for l in 0..lod_count.min(crate::resources::CULL_LOD_MAX as usize) {
                if !skinned {
                    match (l, tess) {
                        (0, Some(st)) => {
                            pass.set_vertex_buffer(0, st.vertex_buffer.slice(..));
                            pass.set_index_buffer(
                                st.index_buffer.slice(..),
                                wgpu::IndexFormat::Uint32,
                            );
                        }
                        _ => {
                            pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
                            pass.set_index_buffer(
                                gpu.index_buffer.slice(..),
                                wgpu::IndexFormat::Uint32,
                            );
                        }
                    }
                }
                pass.set_bind_group(1, geometry, &[ctx.resources.geometry(m, l).1]);
                pass.draw_indexed_indirect(
                    ctx.resources.cull_buffer(),
                    ctx.resources.indirect_args_offset(m, l, *region),
                );
            }
        }
    }
    // Sectioned and one-sided stock draws live outside canonical mesh regions.
    // Count their surviving rasterized triangles too, without a second scene walk.
    if ctx.snapshot.debug_view == DebugView::OverdrawOpaque {
        let mut bindings = super::mesh_bindings::MeshBindings::default();
        for gd in ctx
            .resources
            .graph_draws()
            .iter()
            .chain(ctx.resources.forward_graph_draws())
        {
            if gd.pbr_cull().is_none() {
                continue; // Authored graphs can displace/clip; no stock approximation here.
            }
            let mesh = crate::mesh::MeshId(gd.mesh);
            let gpu = ctx.resources.mesh(mesh);
            let tess = (gd.lod == 0)
                .then(|| ctx.resources.tess_state(mesh))
                .flatten();
            let pipeline = if gpu.skin_buffer.is_some() {
                skinned_pipeline
            } else {
                opaque_pipeline
            };
            pass.set_pipeline(pipeline.for_draw(gd, false));
            bindings.bind(&mut pass, gpu, tess);
            let (geometry, _) = ctx.resources.geometry(0, 0);
            pass.set_bind_group(
                1,
                geometry,
                &[ctx.resources.camera_graph_offset(gd.byte_offset, false)],
            );
            ctx.resources.draw_camera_graph(&mut pass, gd, false);
        }
    }
}
