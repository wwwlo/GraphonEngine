//! `editor_outline` — оверлей редактора (этап 3): силуэт выделенного
//! объекта инвертированным хуллом поверх сцены.
//!
//! Один дро на ВЫДЕЛЕННЫЙ инстанс (этап 25c — мультиподсветка; группировка
//! по мешу — один бинд и один дро на меш за кадр): вершины меша, растянутые
//! вдоль нормалей в шейдере; `first_instance = индекс выделения` — шейдер
//! читает запись инстанса напрямую из storage-буфера (bgl_geometry g1b0),
//! cull-список ему не нужен. Цвет пишется в `fogged` (вход TAA — края
//! сглаживаются), глубина read-only: хулл честно перекрывается остальной
//! сценой.

/// Стадия `editor_outline`: рисует только при активном выделении.
pub fn run(ctx: &mut crate::stage::FrameContext) {
    if ctx.snapshot.selected.is_empty() {
        ctx.note_skip("нет выделения");
        return;
    }
    ctx.note_pass("editor outline");
    let rt = &ctx.resources.rt;
    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("editor outline"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &rt.fogged,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            },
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
    let (geometry, _) = ctx.resources.geometry(0, 0);
    pass.set_bind_group(1, geometry, &[0]);

    // Группировка выделения по мешу: (меш → индексы инстансов) — бинд и
    // дро на меш, порядок несуществен (хуллы не перекрывают друг друга по
    // цвету: пишут одно и то же значение).
    let mut by_mesh: std::collections::BTreeMap<u32, Vec<u32>> = Default::default();
    for &sel in &ctx.snapshot.selected {
        if let Some(instance) = ctx.snapshot.instances.get(sel as usize) {
            by_mesh.entry(instance.mesh.0).or_default().push(sel);
        }
    }
    for (_mesh, sels) in by_mesh {
        // Индексы одного меша подряд — компактный мульти-дро.
        let mut runs: Vec<(u32, u32)> = Vec::new();
        for &sel in &sels {
            match runs.last_mut() {
                Some((_, end)) if *end == sel => *end += 1,
                _ => runs.push((sel, sel + 1)),
            }
        }
        let Some(instance) = ctx.snapshot.instances.get(sels[0] as usize) else {
            continue;
        };
        let Some(gpu) = ctx.resources.meshes.get(&instance.mesh) else {
            continue;
        };
        pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
        pass.set_index_buffer(gpu.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
        for (first, last) in runs {
            // Уровень 0 (49d): контур выделения по полной геометрии LOD0;
            // уровень выбранного инстанса контуру недоступен (выбор в
            // build_instance_record, в снапшот не пишется).
            pass.draw_indexed(0..gpu.lod0_index_count(), 0, first..last);
        }
    }
}
