//! `editor_outline` — оверлей редактора (этап 3): силуэт выделенного
//! объекта инвертированным хуллом поверх сцены.
//!
//! Один дро на кадр: вершины меша выделенного инстанса, растянутые вдоль
//! нормалей в шейдере; `first_instance = индекс выделения` — шейдер читает
//! запись инстанса напрямую из storage-буфера (bgl_geometry g1b0), cull-список
//! ему не нужен. Цвет пишется в `fogged` (вход TAA — края сглаживаются),
//! глубина read-only: хулл честно перекрывается остальной сценой.

/// Стадия `editor_outline`: рисует только при активном выделении.
pub fn run(ctx: &mut crate::stage::FrameContext) {
    let Some(selected) = ctx.snapshot.selected else {
        return;
    };
    let idx = selected as usize;
    let Some(instance) = ctx.snapshot.instances.get(idx) else {
        return;
    };
    let gpu = &ctx.resources.meshes[&instance.mesh];
    let rt = &ctx.resources.rt;

    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("editor outline"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &rt.fogged,
            resolve_target: None,
            ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
            depth_slice: None,
        })],
        // Read-only depth (приём фазы 5f): depth_ops: None + запись off в
        // пайплайне — иначе конфликт usage с готовой глубиной GBuffer.
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: &rt.depth,
            depth_ops: None,
            stencil_ops: None,
        }),
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });

    pass.set_pipeline(&ctx.resources.outline_pipeline);
    pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
    // Группа геометрии без динамического offset: шейдер читает instances
    // напрямую по instance_index, cull-биндинг (g1b1) не используется.
    let (geometry, _) = ctx.resources.geometry(0);
    pass.set_bind_group(1, geometry, &[0]);
    pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
    pass.set_index_buffer(gpu.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
    // instance_index стартует с индекса выделенного (instances = idx..idx+1).
    let first = selected;
    pass.draw_indexed(0..gpu.index_count, 0, first..first + 1);
}
