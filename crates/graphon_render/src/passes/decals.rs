//! `decals` — deferred-декали: объёмы проецируются в GBuffer0 с alpha-blend
//! (пятна/подтёки). Глубина читается (LessEqual, без записи); нормали и
//! roughness не трогаются (фаза 3 — в Unigine для этого копируют каналы).

use crate::stage::FrameContext;

pub fn run(ctx: &mut FrameContext) {
    if ctx.snapshot.decals.is_empty() {
        ctx.note_skip("нет декалей");
        return;
    }

    ctx.note_pass("decals");
    let rt = &ctx.resources.rt;
    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("decals"),
        color_attachments: &[
            Some(wgpu::RenderPassColorAttachment {
                view: &rt.light_buffer,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                depth_slice: None,
            }),
            Some(wgpu::RenderPassColorAttachment {
                view: &rt.gbuffer0,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                depth_slice: None,
            }),
            Some(wgpu::RenderPassColorAttachment {
                view: &rt.gbuffer1,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                depth_slice: None,
            }),
            Some(wgpu::RenderPassColorAttachment {
                view: &rt.gbuffer2,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                depth_slice: None,
            }),
            Some(wgpu::RenderPassColorAttachment {
                view: &rt.velocity,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                depth_slice: None,
            }),
            Some(wgpu::RenderPassColorAttachment {
                view: &rt.mask,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                depth_slice: None,
            }),
        ],
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: &rt.depth,
            depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store }),
            stencil_ops: None,
        }),
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });

    pass.set_pipeline(&ctx.resources.decal_pipeline);
    pass.set_bind_group(0, ctx.resources.frame_group(), &[]);

    // Куб-геометрия общая, бинд-группа — на декаль.
    let cube = ctx.resources.mesh(crate::mesh::MeshId::CUBE);
    pass.set_vertex_buffer(0, cube.vertex_buffer.slice(..));
    pass.set_index_buffer(cube.index_buffer.slice(..), wgpu::IndexFormat::Uint32);

    let count = ctx.snapshot.decals.len().min(crate::snapshot::MAX_DECALS);
    for i in 0..count {
        pass.set_bind_group(1, ctx.resources.decal(i), &[]);
        pass.draw_indexed(0..cube.index_count, 0, 0..1);
    }
}
