//! `point_shadow` — тени точечных источников (38d): 6 depth-пассов на огонь
//! в атласе 4096² (тайлы 512², сетка 8×8; до 6 огней = 36 тайлов). Кастеры —
//! draw_indexed_indirect по per-(грань, меш) спискам shadow_cull-буфера
//! (грани — объёмы 4..N после каскадов). Глубина — линейная дистанция/радиус
//! (vs_point_shadow), сэмплинг — point_shadow_factor в common.wgsl.

use crate::csm::{POINT_SHADOW_GRID, POINT_SHADOW_TILE};
use crate::mesh::MeshId;
use crate::stage::FrameContext;

pub fn run(ctx: &mut FrameContext) {
    let has_sun = ctx.snapshot.sun.map(|s| s.intensity > 0.0).unwrap_or(false);
    // Слот-база граней: после каскадов (объёмы записаны подряд CPU). Число
    // каскадов кадра — из контекста (настройка 1..4; 0 — солнца нет).
    let cascade_count = ctx.shadow_cascade_count;
    debug_assert!(has_sun || cascade_count == 0);
    // Число граней считает CPU (тот же point_shadow_selection): объёмы
    // буфера минус каскады. Хранить в снапшоте не нужно — читаем заголовок
    // раскладки: face_count передаётся через FrameContext (см. stage.rs).
    let face_count = ctx.shadow_point_faces;
    if face_count == 0 {
        // Мир заменён (№6 аудита смены сцен): атлас может хранить тайлы огней
        // прежней сцены. Сэмплинга сейчас нет (cone.z = 0 у всех огней), но
        // атлас живёт в диагностике «Конвейера» — гасим одним пустым пассом
        // (Clear игнорирует вьюпорт, как в первом пассе ниже).
        if ctx.scene_changed {
            // Сброс атласа (Clear) — отдельный пасс отчёта со своей парой.
            let stamp = ctx.gpu_stamp("point shadow clear");
            let _clear = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("point shadow atlas clear"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &ctx.resources.point_shadow_atlas_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: stamp,
                occlusion_query_set: None,
                multiview_mask: None,
            });
        }
        ctx.note_skip("нет теневых огней");
        return;
    }

    let mesh_count = ctx.snapshot.meshes.len();
    // Копия таблицы: borrow resources не живёт через note_pass (ctx mutable).
    let section_base = ctx.resources.frame_shadow_slots().0.to_vec();
    let tile = POINT_SHADOW_TILE as f32;
    for face in 0..face_count {
        let stamp = ctx.gpu_stamp(format!("point shadow face {face}"));
        // Первый пасс чистит ВЕСЬ атлас (Clear игнорирует вьюпорт), остальные
        // догружают свои тайлы поверх — паттерн shadow_csm.
        let load = if face == 0 {
            wgpu::LoadOp::Clear(1.0)
        } else {
            wgpu::LoadOp::Load
        };
        let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("point shadow face"),
            color_attachments: &[],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &ctx.resources.point_shadow_atlas_view,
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

        // Тайл грани: k*6+f подряд слева направо, сверху вниз (совпадает с
        // раскладкой point_shadow_factor: tile = base + face).
        let x = ((face % POINT_SHADOW_GRID as usize) as f32) * tile;
        let y = ((face / POINT_SHADOW_GRID as usize) as f32) * tile;
        pass.set_viewport(x, y, tile, tile, 0.0, 1.0);
        pass.set_scissor_rect(
            (face % POINT_SHADOW_GRID as usize) as u32 * POINT_SHADOW_TILE,
            (face / POINT_SHADOW_GRID as usize) as u32 * POINT_SHADOW_TILE,
            POINT_SHADOW_TILE,
            POINT_SHADOW_TILE,
        );

        pass.set_pipeline(&ctx.resources.shadow_point_pipeline);
        let (geometry, list_offset) = ctx.resources.geometry(0, 0);
        pass.set_bind_group(1, geometry, &[list_offset]);

        let volume = cascade_count + face;
        let group = ctx.resources.point_face_vp_group(face);
        // Пары (меш, локальная секция) кадра — как в каскадах (41c без
        // капа 4); пассы маппят их в слоты таблицей stage.
        let pairs = ctx
            .resources
            .shadow_draw_pairs(&ctx.snapshot.instances, mesh_count);
        for (mesh_i, locals) in &pairs {
            let gpu = ctx.resources.mesh(MeshId(*mesh_i as u32));
            // Динамические оффсеты группы 0: слот огня (позиция + 1/радиус),
            // список кастеров (грань, слот). Позицию огня vs берёт из слота —
            // глубина линейная, каскадная mesh-страховка не нужна (списки
            // per-грань корректны by construction).
            match &gpu.skin_buffer {
                Some(skin) => {
                    pass.set_pipeline(&ctx.resources.shadow_point_skinned_pipeline);
                    pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
                    pass.set_vertex_buffer(1, skin.slice(..));
                }
                None => {
                    pass.set_pipeline(&ctx.resources.shadow_point_pipeline);
                    pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
                }
            }
            pass.set_index_buffer(gpu.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
            for local in locals {
                let slot = (section_base[*mesh_i as usize] + local) as usize;
                pass.set_bind_group(
                    0,
                    group,
                    &[
                        ctx.resources.point_face_offset(face, *mesh_i as usize),
                        ctx.resources.shadow_list_offset(volume, slot),
                    ],
                );
                pass.draw_indexed_indirect(
                    ctx.resources.shadow_cull_buffer(),
                    ctx.resources.shadow_args_offset(volume, slot),
                );
            }
        }

        // SG-бакеты: per-графный срез альфы (глубина — линейная дистанция).
        crate::passes::shadow::draw_sg_buckets(
            &ctx.resources,
            &mut pass,
            crate::passes::shadow::point_sg_vp_index(face),
            true,
        );
        // Particle casters: alpha-only depth (линейная дистанция/радиус).
        if ctx.snapshot.particles_enabled {
            crate::passes::particles::draw_particle_casters(
                &ctx.resources,
                &mut pass,
                &ctx.snapshot.particles,
                crate::passes::shadow::point_sg_vp_index(face),
                true,
            );
        }
    }
}
