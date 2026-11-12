//! `debug_wireframe` — wireframe-каркас сцены (этап 34d, режим 32).
//!
//! Те же indirect-дро, что у gbuffer-пасса, но index-буфер — edge-список
//! меша (уникальные рёбра, паддинг до длины треугольного буфера, см.
//! mesh.rs). LightBuffer чистится тёмным и рисуется линиями; глубина
//! read-only (скрытые линии за поверхностями не видны). Свет-стадии
//! скипнуты гейтом в encode_stages, композит показывает light_raw.

use crate::debug_view::DebugView;
use crate::stage::FrameContext;

/// Тёмный фон wireframe (clear LightBuffer перед линиями).
const WIREFRAME_BG: wgpu::Color = wgpu::Color {
    r: 0.035,
    g: 0.04,
    b: 0.05,
    a: 1.0,
};

pub fn run(ctx: &mut FrameContext) {
    if ctx.snapshot.debug_view != DebugView::Wireframe {
        ctx.note_skip("режим не Wireframe");
        return;
    }
    ctx.note_pass("debug wireframe");
    let rt = &ctx.resources.rt;
    let stamp = ctx.gpu_stamp();
    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("debug wireframe"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &rt.light_buffer,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(WIREFRAME_BG),
                store: wgpu::StoreOp::Store,
            },
            depth_slice: None,
        })],
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: &rt.depth,
            depth_ops: Some(wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            }),
            stencil_ops: None,
        }),
        timestamp_writes: stamp,
        occlusion_query_set: None,
        multiview_mask: None,
    });

    // Прямой список Opaque: indirect-дро по мешам с edge-индексами
    // (args те же — edge-буфер паддингом выровнен до треугольного).
    pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
    for m in 0..ctx.snapshot.meshes.len() {
        let gpu = ctx.resources.mesh(crate::mesh::MeshId(m as u32));
        // Тесс-меши: edge-буфер дополнен паддингом до базового LOD0, а в
        // слоте 0 cull-аргументов лежит тесселированный indexCount — indirect
        // дал бы чтение за краем. Пропускаем: секционный список ниже рисует
        // эти меши базовой геометрией (достаточно для отладочного вида).
        if ctx
            .resources
            .tess_state(crate::mesh::MeshId(m as u32))
            .is_some()
        {
            continue;
        }
        // Wireframe — уровень 0 (49d): edge-буфер содержит рёбра LOD0,
        // edge-пространство остальных уровней не совпадает с индексным.
        let (geometry, list_offset) = ctx.resources.geometry(m, 0);
        match &gpu.skin_buffer {
            Some(skin) => {
                pass.set_pipeline(&ctx.resources.debug_wireframe_skinned_pipeline);
                pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
                pass.set_vertex_buffer(1, skin.slice(..));
            }
            None => {
                pass.set_pipeline(&ctx.resources.debug_wireframe_pipeline);
                pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
            }
        }
        pass.set_index_buffer(gpu.edge_buffer.slice(..), wgpu::IndexFormat::Uint32);
        pass.set_bind_group(1, geometry, &[list_offset]);
        pass.draw_indexed_indirect(
            ctx.resources.cull_buffer(),
            ctx.resources
                .indirect_args_offset(m, 0, crate::resources::CullRegion::Opaque),
        );
    }

    // SG-инстансы (кулл пропустил их из Opaque-списков): тот же edge-буфер,
    // дефолтная geometry-группа (лейаут wireframe-пайплайна — дефолтный).
    for gd in ctx.resources.graph_draws() {
        let gpu = ctx.resources.mesh(crate::mesh::MeshId(gd.mesh));
        let (geometry, _) = ctx.resources.geometry(0, 0);
        match &gpu.skin_buffer {
            Some(skin) => {
                pass.set_pipeline(&ctx.resources.debug_wireframe_skinned_pipeline);
                pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
                pass.set_vertex_buffer(1, skin.slice(..));
            }
            None => {
                pass.set_pipeline(&ctx.resources.debug_wireframe_pipeline);
                pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
            }
        }
        pass.set_index_buffer(gpu.edge_buffer.slice(..), wgpu::IndexFormat::Uint32);
        pass.set_bind_group(1, geometry, &[gd.byte_offset]);
        pass.draw_indexed(0..gpu.lod0_index_count(), 0, 0..gd.count);
    }

    // Непрозрачный forward (Э3 v2): без паритета forward-объекты невидимы
    // в wireframe. Те же edge-буферы; глубина forward есть — masked-заливка
    // gbuffer-пасса рисуется и в debug-видах (гейт только у debug-override).
    if ctx.snapshot.has_forward {
        // GPU-driven: списки региона Forward; тесс-меши пропускаются тем же
        // доводом, что в Opaque-цикле (секции — бакетным списком ниже).
        for m in 0..ctx.snapshot.meshes.len() {
            let gpu = ctx.resources.mesh(crate::mesh::MeshId(m as u32));
            if ctx
                .resources
                .tess_state(crate::mesh::MeshId(m as u32))
                .is_some()
            {
                continue;
            }
            let (geometry, _) = ctx.resources.geometry(m, 0);
            match &gpu.skin_buffer {
                Some(skin) => {
                    pass.set_pipeline(&ctx.resources.debug_wireframe_skinned_pipeline);
                    pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
                    pass.set_vertex_buffer(1, skin.slice(..));
                }
                None => {
                    pass.set_pipeline(&ctx.resources.debug_wireframe_pipeline);
                    pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
                }
            }
            pass.set_index_buffer(gpu.edge_buffer.slice(..), wgpu::IndexFormat::Uint32);
            pass.set_bind_group(
                1,
                geometry,
                &[ctx.resources.forward_geometry_offset(m, 0)],
            );
            pass.draw_indexed_indirect(
                ctx.resources.cull_buffer(),
                ctx.resources
                    .indirect_args_offset(m, 0, crate::resources::CullRegion::Forward),
            );
        }
        // SG/секции непрозрачного forward: бакеты forward_graph_draws.
        for gd in ctx.resources.forward_graph_draws() {
            let gpu = ctx.resources.mesh(crate::mesh::MeshId(gd.mesh));
            let (geometry, _) = ctx.resources.geometry(0, 0);
            match &gpu.skin_buffer {
                Some(skin) => {
                    pass.set_pipeline(&ctx.resources.debug_wireframe_skinned_pipeline);
                    pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
                    pass.set_vertex_buffer(1, skin.slice(..));
                }
                None => {
                    pass.set_pipeline(&ctx.resources.debug_wireframe_pipeline);
                    pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
                }
            }
            pass.set_index_buffer(gpu.edge_buffer.slice(..), wgpu::IndexFormat::Uint32);
            pass.set_bind_group(1, geometry, &[gd.byte_offset]);
            pass.draw_indexed(0..gpu.lod0_index_count(), 0, 0..gd.count);
        }
    }
}
