//! `particles` — билборды партикл-систем (этап 17).
//!
//! CPU-симуляция мира уже записала кадр в `RenderSnapshot.particles`
//! (загрузка буфера — в `Renderer::render`, как у инстансов); этот пасс
//! только кодирует дро: по одному draw(0..6, диапазон системы) на батч,
//! сгруппированный в два render-пасса по режиму блендинга.
//!
//! Пишем в `gi_applied` с LoadOp::Load — стадия стоит ПОСЛЕ gi_apply и ДО
//! volumetric_fog, поэтому частицы честно попадают в туман и в scene_color
//! (преломления стекла). Depth read-only: шейдер сэмплирует глубину для
//! мягких частиц, писать её не нужно (прозрачные).
//!
//! Ветка PathTrace (mode 14) пасс пропускает — там кадр рисует трассировщик.

use crate::debug_view::DebugView;
use crate::resources::UNIFORM_SLOT_BYTES;
use crate::snapshot::MAX_PARTICLE_SYSTEMS;
use crate::stage::FrameContext;

/// Смещение uniform-слота системы (байты): слоты по UNIFORM_SLOT_BYTES.
fn params_offset(system: usize) -> u32 {
    (system as u64 * UNIFORM_SLOT_BYTES) as u32
}

pub fn run(ctx: &mut FrameContext) {
    if ctx.snapshot.debug_view == DebugView::PathTrace || !ctx.snapshot.particles_enabled {
        ctx.note_skip("PathTrace или частицы выключены");
        return;
    }
    let draws = &ctx.snapshot.particles.draws;
    if draws.is_empty() || ctx.snapshot.particles.records.is_empty() {
        ctx.note_skip("нет партикл-систем");
        return;
    }
    // Два прохода по режимам блендинга: additive (порядок не важен) и
    // alpha (записи уже отсортированы CPU back-to-front в кадре мира).
    for additive in [true, false] {
        let batch: Vec<(usize, &crate::snapshot::ParticleDraw)> = draws
            .iter()
            .take(MAX_PARTICLE_SYSTEMS)
            .enumerate()
            .filter(|(_, d)| d.count > 0 && d.additive == additive)
            .collect();
        if batch.is_empty() {
            continue;
        }
        ctx.note_pass(if additive {
            "particles additive"
        } else {
            "particles alpha"
        });
        let rt = &ctx.resources.rt;
        let stamp = ctx.gpu_stamp();
        let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(if additive {
                "particles additive"
            } else {
                "particles alpha"
            }),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                // gi_applied с мип-цепочкой — attachment строго single-mip.
                view: &rt.gi_applied_mips[0],
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            // Read-only depth (depth_ops: None; в пайплайне write=false):
            // шейдер сэмплирует глубину для мягких частиц.
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &rt.depth,
                depth_ops: None,
                stencil_ops: None,
            }),
            timestamp_writes: stamp,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(if additive {
            &ctx.resources.particle_pipeline_additive
        } else {
            &ctx.resources.particle_pipeline_alpha
        });
        pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
        pass.set_vertex_buffer(0, ctx.resources.particle_quad().slice(..));
        for (system, d) in batch {
            pass.set_bind_group(1, ctx.resources.particle_group(), &[params_offset(system)]);
            pass.draw(0..6, d.first..d.first + d.count);
        }
    }
}
