//! `shadow_csm` — каскадные тени солнца в атласе 4096² (2×2 тайла по 2048).
//!
//! Каждый каскад — свой depth-only пасс со своим вьюпортом-тайлом и своей
//! матрицей cascade_vp (группа 0). Сэмплинг атласа — в shadow_march.wgsl.
//! Кастеры (38c) — draw_indexed_indirect по per-(каскад, меш) спискам
//! shadow_cull-буфера: cs_shadow_cull отобрал их по фрустуму каскада
//! (Z-пэд покрывает кастеров за кадром) и флагу cast_shadows (38a).

use crate::csm::SHADOW_TILE_SIZE;
use crate::mesh::MeshId;
use crate::stage::FrameContext;

pub fn run(ctx: &mut FrameContext) {
    let has_sun = ctx.snapshot.sun.map(|s| s.intensity > 0.0).unwrap_or(false);
    if !has_sun {
        ctx.note_skip("нет солнца");
        return; // без солнца атлас не нужен (volume_count = 0 — списки пусты)
    }

    let mesh_count = ctx.snapshot.meshes.len();
    for cascade in 0..crate::draw_list::SHADOW_CASCADES {
        ctx.note_pass(format!("shadow cascade {cascade}"));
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
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });

        // Тайл каскада в атласе: 2×2, v растёт вниз (совпадает с shader-тайлами).
        let tile = SHADOW_TILE_SIZE as f32;
        let x = (cascade % 2) as f32 * tile;
        let y = (cascade / 2) as f32 * tile;
        pass.set_viewport(x, y, tile, tile, 0.0, 1.0);
        pass.set_scissor_rect(x as u32, y as u32, SHADOW_TILE_SIZE, SHADOW_TILE_SIZE);

        pass.set_pipeline(&ctx.resources.shadow_pipeline);
        let (geometry, list_offset) = ctx.resources.geometry(0, 0);
        pass.set_bind_group(1, geometry, &[list_offset]);

        // Кастеры каскада (38c): indirect по спискам cs_shadow_cull вместо
        // прежнего полного перебора «все инстансы × каждый меш» с отбросом
        // чужих в вершинном шейдере. Динамические оффсеты группы 0: слот
        // mesh_sel + список кастеров (каскад, меш) — vs_shadow берёт
        // инстансы косвенно; mesh_sel оставлен страховкой от «линз».
        // Скин-меши (этап 13c) — skinned-пайплайн + вторая vertex-запись.
        for mesh_i in 0..mesh_count {
            let gpu = ctx.resources.mesh(MeshId(mesh_i as u32));
            // Секции (пер-section тени листвы): каждая секция — свой дро со
            // своим диапазоном индексов и материалами; пустые (indexCount 0)
            // indirect-дро — легитимный no-op.
            for section in 0..crate::resources::SHADOW_SECTIONS as usize {
                pass.set_bind_group(
                    0,
                    vp_group,
                    &[
                        (mesh_i as u32) * 256,
                        ctx.resources.shadow_list_offset(cascade, mesh_i, section),
                    ],
                );
                match &gpu.skin_buffer {
                    Some(skin) => {
                        pass.set_pipeline(&ctx.resources.shadow_skinned_pipeline);
                        pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
                        pass.set_vertex_buffer(1, skin.slice(..));
                    }
                    None => {
                        pass.set_pipeline(&ctx.resources.shadow_pipeline);
                        pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
                    }
                }
                pass.set_index_buffer(gpu.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed_indirect(
                    ctx.resources.shadow_cull_buffer(),
                    ctx.resources.shadow_args_offset(cascade, mesh_i, section),
                );
            }
        }
    }
}
