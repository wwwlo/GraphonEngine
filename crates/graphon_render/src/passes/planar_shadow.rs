//! `planar_shadow` — тени солнца внутри planar-отражения (план снятия
//! ограничений, Э4): собственный мини-CSM зеркальной камеры. Два каскада
//! по 1024² в верхнем ряду выделенного атласа 2048² (та же 2×2-тайловая
//! конвенция каскадного выбора марша — cascade_tile(k)); матрицы каскадов
//! и сплиты едут в зеркальном Frame-uniform'е (frame.csm/splits — пишет
//! prepare), шейдинг зеркала маршит по атласу вместо экранного shadow_vis
//! главной камеры (shading.wgsl, флаг debug_extra.z).
//!
//! Списки инстансов — СВОИ, на CPU в prepare (все кастеры меша с
//! cast_shadows, кап SHADOW_LIST_CAP на меш): cs_shadow_cull зеркальный
//! объём не обрабатывает, буфера куллера не трогаем. Границы v1:
//! тесселированные меши рисуются базовыми буферами (силуэт зеркальной
//! тени грубее главной), SG-бакеты в атлас зеркала не рисуются (вода и
//! графы не отбрасывают тень в отражение) — дефолтный материал срезает
//! альфу по material_tex, как в главном CSM.

use crate::stage::FrameContext;

pub fn run(ctx: &mut FrameContext) {
    let has_sun = ctx.snapshot.sun.map(|s| s.intensity > 0.0).unwrap_or(false);
    if !has_sun {
        ctx.note_skip("нет солнца");
        return;
    }
    if !ctx.snapshot.planar.shadows {
        ctx.note_skip("тени зеркала выключены");
        return;
    }
    // Гейт общий с prepare (там же заливка vp/списков) — менять синхронно.
    // Меши с кастерами кадра (GPU-буферы ленивы — рисуем только их;
    // списки prepare заполнен теми же инстансами).
    let caster_meshes: Vec<u32> = {
        let mut seen = vec![false; ctx.snapshot.meshes.len()];
        let mut out = Vec::new();
        for inst in &ctx.snapshot.instances {
            if !inst.cast_shadows {
                continue;
            }
            let m = inst.mesh.0 as usize;
            if m < seen.len() && !seen[m] {
                seen[m] = true;
                out.push(inst.mesh.0);
            }
        }
        out
    };
    for cascade in 0..crate::resources::PLANAR_SHADOW_CASCADES {
        ctx.note_pass(format!("planar shadow cascade {cascade}"));
        let load = if cascade == 0 {
            wgpu::LoadOp::Clear(1.0)
        } else {
            wgpu::LoadOp::Load
        };
        let stamp = ctx.gpu_stamp();
        let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("planar shadow cascade"),
            color_attachments: &[],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &ctx.resources.planar_shadow_atlas_view,
                depth_ops: Some(wgpu::Operations {
                    load,
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: stamp,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        // Тайл каскада: верхний ряд 2×2-сетки марша (cascade_tile).
        let tile = crate::resources::PLANAR_SHADOW_TILE as f32;
        let x = (cascade % 2) as f32 * tile;
        let y = (cascade / 2) as f32 * tile;
        pass.set_viewport(x, y, tile, tile, 0.0, 1.0);
        pass.set_scissor_rect(
            x as u32,
            y as u32,
            crate::resources::PLANAR_SHADOW_TILE,
            crate::resources::PLANAR_SHADOW_TILE,
        );
        // Группа 1 — общая geometry (instances + cull-буфер; offset 0:
        // динамические offset'ы несёт группа 0 теневого лейаута).
        let (geometry, list_offset) = ctx.resources.geometry(0, 0);
        pass.set_bind_group(1, geometry, &[list_offset]);
        let vp_group = &ctx.resources.planar_shadow_vp_groups[cascade];
        // Один дро на меш: свой список инстансов (CPU) и свой аргумент.
        // Меш вне плана кадра — без GPU-буферов (ленивая заливка): skip.
        for mesh_i in &caster_meshes {
            let mesh_i = *mesh_i as u64;
            let Some(gpu) = ctx.resources.mesh_opt(crate::mesh::MeshId(mesh_i as u32)) else {
                continue;
            };
            match &gpu.skin_buffer {
                Some(skin) => {
                    pass.set_pipeline(&ctx.resources.shadow_skinned_pipeline);
                    pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
                    pass.set_vertex_buffer(1, skin.slice(..));
                    pass.set_index_buffer(gpu.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
                }
                None => {
                    pass.set_pipeline(&ctx.resources.shadow_pipeline);
                    pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
                    pass.set_index_buffer(gpu.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
                }
            }
            pass.set_bind_group(
                0,
                vp_group,
                &[
                    (mesh_i as u32) * crate::resources::UNIFORM_SLOT_BYTES as u32,
                    (mesh_i as u32) * crate::resources::PLANAR_SHADOW_LIST_STRIDE as u32,
                ],
            );
            pass.draw_indexed_indirect(
                &ctx.resources.planar_shadow_args,
                mesh_i * 32,
            );
        }
    }
}
