//! `shadow_csm` — каскадные тени солнца в атлас 4096² (2×2 тайла по 2048).
//!
//! Каждый каскад — свой depth-only пасс со своим вьюпортом-тайлом и своей
//! матрицей cascade_vp (группа 0). Сэмплинг атласа — в shadow_march.wgsl.

use crate::csm::SHADOW_TILE_SIZE;
use crate::stage::FrameContext;

pub fn run(ctx: &mut FrameContext) {
    let has_sun = ctx.snapshot.sun.map(|s| s.intensity > 0.0).unwrap_or(false);
    if !has_sun {
        ctx.note_skip("нет солнца");
        return; // без солнца атлас не нужен
    }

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
                depth_ops: Some(wgpu::Operations { load, store: wgpu::StoreOp::Store }),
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
        let (geometry, list_offset) = ctx.resources.geometry(0);
        pass.set_bind_group(1, geometry, &[list_offset]);

        // Тени — ВСЕ инстансы прямым дро (identity: vs_shadow берёт
        // instance_index напрямую): кастеры за фрустумом камеры тоже
        // отбрасывают тень, culled-аргументы здесь неприменимы.
        // Динамический оффсет выбирает id меша — vs_shadow отбрасывает
        // инстансы чужих мешей (без фильтра атлас заполняли «линзы»:
        // матрица земли на сфер/куб-мешах).
        // Скин-меши (этап 13c) — skinned-пайплайн + вторая vertex-запись.
        let instance_count = ctx.snapshot.instances.len().min(crate::snapshot::MAX_INSTANCES) as u32;
        for mesh_i in 0..ctx.snapshot.meshes.len() {
            let gpu = ctx.resources.mesh(crate::mesh::MeshId(mesh_i as u32));
            pass.set_bind_group(0, vp_group, &[(mesh_i as u32) * 256]);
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
            pass.draw_indexed(0..gpu.index_count, 0, 0..instance_count);
        }
    }
}
