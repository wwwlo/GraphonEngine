//! `forward_transparent` — реалтайм-стекло (webray-диэлектрик, 2026-09-24).
//!
//! Прозрачные инстансы (cull-буфер, trans-списки — см. cull.wgsl) рисуются
//! forward-проходом ПОВЕРХ готового кадра: в этот момент `fogged` уже
//! содержит сцену с туманом (вход TAA). Два дро:
//!   1) blit `fogged → scene_color` — копия-исходник (сэмплировать
//!      attachment нельзя);
//!   2) glass-дро по trans-спискам indirect: честный Снелл + экранные
//!      пробы отражения/преломления по scene_color, Шлик-смесь — пишет
//!      в `fogged` (replace: фон уже внутри преломлённого сэмпла).
//! Depth read-only, без записи velocity — TAA держит стекло общими клампами.
//!
//! Ветка PathTrace (mode 14) пасс пропускает — там кадр рисует трассировщик.

use crate::debug_view::DebugView;
use crate::resources::CullRegion;
use crate::stage::FrameContext;

pub fn run(ctx: &mut FrameContext) {
    if ctx.snapshot.debug_view == DebugView::PathTrace || !ctx.snapshot.glass_enabled {
        ctx.note_skip("PathTrace или стекло выключено");
        return;
    }
    // 1) Копия сцены (fogged уже готов) — вход сэмплирования стекла.
    ctx.note_pass("scene color copy");
    ctx.note_pass("glass forward");
    let rt = &ctx.resources.rt;
    {
        let mut copy = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("scene color copy"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &rt.scene_color,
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
        copy.set_pipeline(&ctx.resources.scene_color_copy_pipeline);
        copy.set_bind_group(0, ctx.resources.frame_group(), &[]);
        copy.set_bind_group(1, ctx.resources.scene_color_copy_group(), &[]);
        copy.draw(0..3, 0..1);
    }

    // 2) Стекло по trans-спискам куллинга (indirect на меш).
    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("glass forward"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &rt.fogged,
            resolve_target: None,
            ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
            depth_slice: None,
        })],
        // Read-only depth (depth_ops: None + depth_write_enabled=false в
        // пайплайне): шейдер сэмплирует глубину (screen_probe), поэтому
        // VIEW-usage совместим с attachment-ом.
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: &rt.depth,
            depth_ops: None,
            stencil_ops: None,
        }),
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(&ctx.resources.glass_pipeline);
    pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
    for m in 0..ctx.snapshot.meshes.len() {
        let gpu = ctx.resources.mesh(crate::mesh::MeshId(m as u32));
        pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
        pass.set_index_buffer(gpu.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
        pass.set_bind_group(1, ctx.resources.glass_group(), &[ctx.resources.trans_geometry_offset(m)]);
        pass.draw_indexed_indirect(
            ctx.resources.cull_buffer(),
            ctx.resources.indirect_args_offset(m, CullRegion::Transparent),
        );
    }

    // Шейдер-графы стекла (SG3): прозрачные с кастомным tint кулл пропустил
    // (из trans-списков) — рисуем по CPU-спискам вариантом графа; ошибка
    // компиляции — дефолтный glass-пайплайн.
    for gd in ctx.resources.glass_graph_draws() {
        let variant = ctx.resources.surface_variant(gd.variant);
        let gpu = ctx.resources.mesh(crate::mesh::MeshId(gd.mesh));
        let pipeline = match &variant.glass {
            Some(p) if variant.error.is_none() => p,
            _ => &ctx.resources.glass_pipeline,
        };
        pass.set_pipeline(pipeline);
        pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
        pass.set_index_buffer(gpu.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
        // SG8: живой вариант — SG-группа со страницей параметров; фолбэк —
        // дефолтная glass-группа (лейауты разные).
        if variant.error.is_none() && variant.glass.is_some() {
            pass.set_bind_group(
                1,
                ctx.resources.glass_sg(),
                &[gd.byte_offset, gd.params_offset],
            );
        } else {
            pass.set_bind_group(1, ctx.resources.glass_group(), &[gd.byte_offset]);
        }
        pass.draw_indexed(0..gpu.index_count, 0, 0..gd.count);
    }
}
