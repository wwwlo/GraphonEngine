//! `editor_outline` — контур выделения редактора (этап 3, стиль Unity):
//! не хулл-оболочка, а край маски выделенных объектов.
//!
//! Шаг 1 — маска (R8): выделенные инстансы заливаются по готовой глубине
//! сцены (read-only LessEqual): загороженные части маски не дают, контур
//! честно рвётся за геометрией. Группировка по мешу — один бинд и один
//! дро на меш за кадр; шейдер читает запись инстанса напрямую из
//! storage-буфера (bgl_geometry g1b0), cull-список не нужен.
//!
//! Шаг 2 — контур: fullscreen крест Робертса по маске (радиусы 1 и 2,
//! ~2 px) пишет оранжевую линию с мягкой альфой в `fogged` (вход TAA —
//! край сглаживается). Толщина постоянна в пикселях на любой дистанции —
//! в отличие от прежнего мирового хулла; плоскости тоже получают силуэт.

/// Стадия `editor_outline`: рисует только при активном выделении.
pub fn run(ctx: &mut crate::stage::FrameContext) {
    if ctx.snapshot.selected.is_empty() {
        ctx.note_skip("нет выделения");
        return;
    }
    let stamp = ctx.gpu_stamp("editor outline");
    let rt = &ctx.resources.rt;

    // --- Шаг 1: маска выделения ------------------------------------------
    {
        let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("editor selection mask"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &rt.selection_mask,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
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
            timestamp_writes: stamp,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&ctx.resources.selection_mask_pipeline);
        pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
        // Группа геометрии без динамического offset: шейдер читает instances
        // напрямую по instance_index, cull-биндинг (g1b1) не используется.
        let (geometry, _) = ctx.resources.geometry(0, 0);
        pass.set_bind_group(1, geometry, &[0]);

        // Группировка выделения по мешу: (меш → индексы инстансов) — бинд и
        // дро на меш; порядок несуществен (маска монохромна).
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
                // Уровень 0 (49d): маска по полной геометрии LOD0; уровень
                // выбранного инстанса маске недоступен (выбор в
                // build_instance_record, в снапшот не пишется).
                pass.draw_indexed(0..gpu.lod0_index_count(), 0, first..last);
            }
        }
    }

    // --- Шаг 2: контур маски → fogged --------------------------------------
    {
        // Метка edge-пасса: стадия держит два instrumented-пасса (маска +
        // контур), каждый со своей парой таймстампов.
        let stamp = ctx.gpu_stamp("editor outline edge");
        let rt = &ctx.resources.rt;
        let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("editor outline edge"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &rt.fogged,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            timestamp_writes: stamp,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&ctx.resources.outline_edge_pipeline);
        pass.set_bind_group(0, &ctx.resources.outline_mask_group, &[]);
        pass.draw(0..3, 0..1);
    }
}
