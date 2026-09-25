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
use crate::stage::FrameContext;

pub fn run(ctx: &mut FrameContext) {
    if ctx.snapshot.debug_view == DebugView::PathTrace || !ctx.snapshot.glass_enabled {
        return;
    }
    let rt = &ctx.resources.rt;

    // 1) Копия сцены (fogged уже готов) — вход сэмплирования стекла.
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
    for m in 0..ctx.snapshot.meshes.len().min(crate::mesh::MAX_MESHES) {
        let gpu = ctx.resources.mesh(crate::mesh::MeshId(m as u32));
        pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
        pass.set_index_buffer(gpu.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
        pass.set_bind_group(
            1,
            ctx.resources.glass_group(),
            &[crate::resources::FrameResources::trans_geometry_offset(m)],
        );
        pass.draw_indexed_indirect(
            ctx.resources.cull_buffer(),
            crate::resources::FrameResources::indirect_args_offset(m, true),
        );
    }
}
