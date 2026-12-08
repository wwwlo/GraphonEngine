//! `shadow_csm` — каскадные тени солнца в атласе 4096² (2×2 тайла по 2048).
//!
//! Каждый каскад — свой depth-only пасс со своим вьюпортом-тайлом и своей
//! матрицей cascade_vp (группа 0). Сэмплинг атласа — в shadow_march.wgsl.
//! Кастеры (38c) — draw_indexed_indirect по per-(каскад, меш) спискам
//! shadow_cull-буфера: cs_shadow_cull отобрал их по фрустуму каскада
//! (Z-пэд покрывает кастеров за кадром) и флагу cast_shadows (38a).

use crate::draw_list::SHADOW_CASCADES;
use crate::mesh::MeshId;
use crate::stage::FrameContext;

/// CPU-бакеты SG-инстансов (per-графный срез альфы в тенях): единственный
/// путь SG в атлас — cs_shadow_cull их из списков отсекает (params2.z).
/// Рисуются после indirect-цикла объёма: вариант своим теневым пайплайном
/// (граф редуцирован до «Альфы»), варианты без теневого модуля (Glass/Post/
/// raw/free/битый граф) — общим default-пайплайном кадра (семантика
/// fs_shadow по CPU-слотам). `point` — объём грань точечного: пайплайны
/// с линейной глубиной (дистанция/радиус).
pub(crate) fn draw_sg_buckets(
    resources: &crate::resources::FrameResources,
    pass: &mut wgpu::RenderPass<'_>,
    vp_index: usize,
    volume_index: usize,
    point: bool,
) {
    let vp_group = resources.shadow_sg_vp(vp_index);
    let geom_group = resources.shadow_geometry_sg();
    let sel_offset = if point {
        resources.point_face_offset(vp_index - SHADOW_CASCADES, 0)
    } else {
        0
    };
    for (draw_index, gd) in resources.shadow_graph_draws().iter().enumerate() {
        if !resources.shadow_graph_visible(draw_index, volume_index) {
            continue;
        }
        let gpu = resources.mesh(MeshId(gd.mesh));
        let v = resources.surface_variant(gd.variant);
        let (p, ps) = match (v.error.is_none(), point) {
            // Живой surface-вариант: свои теневые пайплайны (каскад/грань).
            (true, false) => match (&v.shadow, &v.shadow_skinned) {
                (Some(p), Some(ps)) => (p, ps),
                _ => (
                    &resources.shadow_sg_default_pipeline,
                    &resources.shadow_sg_default_skinned_pipeline,
                ),
            },
            (true, true) => match (&v.shadow_point, &v.shadow_point_skinned) {
                (Some(p), Some(ps)) => (p, ps),
                _ => (
                    &resources.shadow_sg_default_point_pipeline,
                    &resources.shadow_sg_default_point_skinned_pipeline,
                ),
            },
            // Error-вариант: gbuffer рисует дефолтным — тень того же тела
            // тем же дефолтным телом (материальный срез).
            (false, false) => (
                &resources.shadow_sg_default_pipeline,
                &resources.shadow_sg_default_skinned_pipeline,
            ),
            (false, true) => (
                &resources.shadow_sg_default_point_pipeline,
                &resources.shadow_sg_default_point_skinned_pipeline,
            ),
        };
        let tess = resources.tess_state(MeshId(gd.mesh));
        match (&gpu.skin_buffer, tess) {
            (Some(skin), _) => {
                pass.set_pipeline(ps);
                pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
                pass.set_vertex_buffer(1, skin.slice(..));
                pass.set_index_buffer(gpu.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
            }
            (None, Some(st)) if gd.lod == 0 => {
                // Тесселяция: уровень 0 — тесселированные буферы (encode
                // масштабировал диапазон бакета под них).
                pass.set_pipeline(p);
                let (vb, ib) = if st.stage2_active {
                    (
                        st.vertex_buffer2
                            .as_ref()
                            .expect("stage2_active — буферы есть"),
                        st.index_buffer2
                            .as_ref()
                            .expect("stage2_active — буферы есть"),
                    )
                } else {
                    (&st.vertex_buffer, &st.index_buffer)
                };
                pass.set_vertex_buffer(0, vb.slice(..));
                pass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
            }
            (None, _) => {
                pass.set_pipeline(p);
                pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
                pass.set_index_buffer(gpu.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
            }
        }
        // Группа 0: point VS читает sel своего огня; shadow_list шаблон
        // не читает (CPU-дро идёт по cull-слоту) — offset 0. Группа 1:
        // регион списка + страница параметров бакета.
        pass.set_bind_group(0, vp_group, &[sel_offset, 0]);
        pass.set_bind_group(1, geom_group, &[gd.byte_offset, gd.params_offset]);
        pass.draw_indexed(
            gd.first_index..gd.first_index + gd.index_count,
            0,
            0..gd.count,
        );
    }
}

/// Индекс группы 0 теневых SG-пайплайнов для грани точечного источника
/// (вектор каскад-мажорный: 0..SHADOW_CASCADES каскады, далее грани).
pub(crate) fn point_sg_vp_index(face: usize) -> usize {
    SHADOW_CASCADES + face
}

pub fn run(ctx: &mut FrameContext) {
    let has_sun = ctx.snapshot.sun.map(|s| s.intensity > 0.0).unwrap_or(false);
    if !has_sun {
        ctx.note_skip("нет солнца");
        return; // без солнца атлас не нужен (volume_count = 0 — списки пусты)
    }

    // Число каскадов кадра (настройка 1..4; ставится рядом с compute_csm).
    for cascade in 0..ctx.shadow_cascade_count {
        let stamp = ctx.gpu_stamp(format!("shadow cascade {cascade}"));
        let (vp_group, _) = ctx.resources.shadow_vp(cascade);
        // Clear игнорирует scissor и чистит ВЕСЬ атлас: чистит только первый
        // каскад, остальные догружаются поверх (Load).
        let load = if cascade == 0 {
            wgpu::LoadOp::Clear(1.0)
        } else {
            wgpu::LoadOp::Load
        };
        let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("shadow cascade"),
            color_attachments: &[],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &ctx.resources.shadow_atlas_view,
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

        // Тайл каскада в атласе: 2×2, v растёт вниз (совпадает с
        // shader-тайлами). Сторона тайла — из настройки атласа узла «Мир»
        // (атлас/2), а не из константы.
        let tile_size = ctx.snapshot.shadows.validated().tile_size();
        let tile = tile_size as f32;
        let x = (cascade % 2) as f32 * tile;
        let y = (cascade / 2) as f32 * tile;
        pass.set_viewport(x, y, tile, tile, 0.0, 1.0);
        pass.set_scissor_rect(x as u32, y as u32, tile_size, tile_size);

        pass.set_pipeline(&ctx.resources.shadow_pipeline);
        let (geometry, list_offset) = ctx.resources.geometry(0, 0);
        pass.set_bind_group(1, geometry, &[list_offset]);

        // Кастеры каскада (38c): indirect по спискам cs_shadow_cull вместо
        // прежнего полного перебора «все инстансы × каждый меш» с отбросом
        // чужих в вершинном шейдере. Динамические оффсеты группы 0: слот
        // mesh_sel + список кастеров (каскад, слот) — vs_shadow берёт
        // инстансы косвенно; mesh_sel оставлен страховкой от «линз».
        // Скин-меши (этап 13c) — skinned-пайплайн + вторая vertex-запись.
        // Слоты меша (41c, без капа 4): пары (меш, локальная секция) из
        // инстансов кадра — только существующие секции рисуют дро; пасс
        // маппит их в слоты той же таблицей, что cs_shadow_cull.
        let pairs = ctx.resources.shadow_draw_pairs();
        let (section_base, total_slots) = ctx.resources.frame_shadow_slots();
        for (mesh_i, locals) in pairs {
            let gpu = ctx.resources.mesh(MeshId(*mesh_i as u32));
            // Уровень дро слота (encode): 0 у каскадов = тесселированный
            // слот тесс-меша (effective-буферы активной стадии), 255 у граней
            // точечных = принудительно базовая геометрия. Раньше биндинг был
            // на меш — уровни различаются МЕЖДУ каскадами, теперь per-слот.
            let tess = ctx.resources.tess_state(MeshId(*mesh_i as u32));
            for local in locals {
                let slot = (section_base[*mesh_i as usize] + *local) as usize;
                let slot_lod = ctx
                    .resources
                    .shadow_slot_lod(cascade, slot, total_slots as usize);
                match &gpu.skin_buffer {
                    Some(skin) => {
                        pass.set_pipeline(&ctx.resources.shadow_skinned_pipeline);
                        pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
                        pass.set_vertex_buffer(1, skin.slice(..));
                        pass.set_index_buffer(
                            gpu.index_buffer.slice(..),
                            wgpu::IndexFormat::Uint32,
                        );
                    }
                    None => {
                        pass.set_pipeline(&ctx.resources.shadow_pipeline);
                        match (slot_lod, tess) {
                            (0, Some(st)) => {
                                let (vb, ib) = if st.stage2_active {
                                    (
                                        st.vertex_buffer2
                                            .as_ref()
                                            .expect("stage2_active — буферы есть"),
                                        st.index_buffer2
                                            .as_ref()
                                            .expect("stage2_active — буферы есть"),
                                    )
                                } else {
                                    (&st.vertex_buffer, &st.index_buffer)
                                };
                                pass.set_vertex_buffer(0, vb.slice(..));
                                pass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                            }
                            _ => {
                                pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
                                pass.set_index_buffer(
                                    gpu.index_buffer.slice(..),
                                    wgpu::IndexFormat::Uint32,
                                );
                            }
                        }
                    }
                }
                pass.set_bind_group(
                    0,
                    vp_group,
                    &[
                        (*mesh_i as u32) * 256,
                        ctx.resources.shadow_list_offset(cascade, slot),
                    ],
                );
                pass.draw_indexed_indirect(
                    ctx.resources.shadow_cull_buffer(),
                    ctx.resources.shadow_args_offset(cascade, slot),
                );
            }
        }

        // SG-бакеты: per-графный срез альфы теневыми SG-пайплайнами.
        draw_sg_buckets(&ctx.resources, &mut pass, cascade, cascade, false);
        // Particle casters: alpha-only depth, те же runs глобального порядка.
        if ctx.snapshot.particles_enabled {
            crate::passes::particles::draw_particle_casters(
                &ctx.resources,
                &mut pass,
                &ctx.snapshot.particles,
                cascade,
                false,
            );
        }
    }
}
