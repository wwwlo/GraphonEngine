//! `forward_lit` — непрозрачный forward-пасс (2026-11-11): shading
//! forward-материалов (render_path=Forward) тем же кодом, что deferred
//! (shading.wgsl), поверх готового кадра. Стоит между `gi_apply` и
//! `volumetric_fog`: вход у него `gi_applied` (deferred-свет + GI + SSR),
//! выход — туда же (Load + replace): deferred под forward-пикселями
//! посчитал мусор из фонового gbuffer (gbuffer рисовал эти инстансы
//! masked-заливкой — depth/velocity/mask только), forward его перекрывает.
//! Туман и TAA достаются штатно; velocity/id валидации истории уже в
//! таргетах (заливка gbuffer).
//!
//! Глубина read-only LessEqual: заливка уже записала точную глубину
//! forward-инстансов — тест пропускает ровно их пиксели. Скип в debug-
//! override режимах (gbuffer рисует debug-пайплайном, заливки нет — глубины
//! forward-объектов в кадре нет) и в PathTrace.

use crate::resources::CullRegion;
use crate::stage::FrameContext;

pub fn run(ctx: &mut FrameContext) {
    if ctx.snapshot.debug_view == crate::debug_view::DebugView::PathTrace {
        ctx.note_skip("PathTrace");
        return;
    }
    ctx.note_pass("forward lit");
    let parity = (ctx.frame_index % 2) as u32;
    let rt = &ctx.resources.rt;
    let stamp = ctx.gpu_stamp();
    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("forward lit"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &rt.gi_applied,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            },
            depth_slice: None,
        })],
        // Read-only глубина (write=false, ops: None — сэмплировать шейдер не
        // должен, поэтому VIEW-usage не обязателен): пиксели forward-объектов
        // проходят тест LessEqual ровно там, где их заливка записала глубину.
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
    pass.set_bind_group(1, ctx.resources.fwd_light_group(parity), &[]);
    // GPU-driven: тот же цикл (меш, LOD), что у gbuffer, но регион Forward и
    // пайплайны forward-шейдинга. Пустые списки — дешёвые пустые дро.
    for m in 0..ctx.snapshot.meshes.len() {
        let mesh_id = crate::mesh::MeshId(m as u32);
        let gpu = ctx.resources.mesh(mesh_id);
        let tess = ctx.resources.tess_state(mesh_id);
        let (geometry, _) = ctx.resources.geometry(m, 0);
        match &gpu.skin_buffer {
            Some(skin) => {
                pass.set_pipeline(&ctx.resources.forward_lit_skinned_pipeline);
                pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
                pass.set_vertex_buffer(1, skin.slice(..));
                pass.set_index_buffer(gpu.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
            }
            None => {
                pass.set_pipeline(&ctx.resources.forward_lit_pipeline);
            }
        }
        let lod_count = ctx
            .snapshot
            .meshes
            .asset(crate::mesh::MeshId(m as u32))
            .lod_count();
        for l in 0..lod_count.min(crate::resources::CULL_LOD_MAX as usize) {
            if gpu.skin_buffer.is_none() {
                set_mesh_buffers(&mut pass, gpu, tess, l);
            }
            pass.set_bind_group(2, geometry, &[ctx.resources.forward_geometry_offset(m, l)]);
            pass.draw_indexed_indirect(
                ctx.resources.cull_buffer(),
                ctx.resources.indirect_args_offset(m, l, CullRegion::Forward),
            );
        }
    }
}

/// Установка vertex/index-буферов слота (общая логика с gbuffer-пассом;
/// дубль set_mesh_buffers в passes/gbuffer.rs — вынести в общее место при
/// третьем потребителе).
fn set_mesh_buffers<'a>(
    pass: &mut wgpu::RenderPass<'a>,
    gpu: &'a crate::mesh::GpuMesh,
    tess: Option<&'a crate::resources::TessGpuState>,
    l: usize,
) {
    match (l, tess) {
        (0, Some(st)) => {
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
        _ => {
            pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
            pass.set_index_buffer(gpu.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
        }
    }
}
