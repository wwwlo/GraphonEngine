//! `particles` — глобально отсортированные билборды всех партикл-систем.
//!
//! CPU пишет записи back-to-front, каждая запись адресует параметры своей
//! системы. Alpha и additive рисуются одним instanced-draw с premultiplied
//! blending: additive возвращает alpha=0. Depth read-only.
//!
//! `particles_distortion` идёт после volumetric_fog и до стекла. Сначала
//! `fogged` копируется в `scene_color`, затем hot-air читает копию и пишет
//! `fogged`: чтения собственного attachment нет.

use crate::debug_view::DebugView;
use crate::snapshot::{ParticleMode, PARTICLE_RECORD_FLOATS};
use crate::stage::FrameContext;

fn record_count(ctx: &FrameContext) -> u32 {
    (ctx.snapshot.particles.records.len() / PARTICLE_RECORD_FLOATS) as u32
}

fn has_visible_mode(ctx: &FrameContext, mode: Option<ParticleMode>) -> bool {
    ctx.snapshot.particles.draws.iter().any(|d| {
        d.visible
            && d.count > 0
            && match mode {
                Some(mode) => d.mode == mode,
                None => d.mode != ParticleMode::Distortion,
            }
    })
}

pub fn run(ctx: &mut FrameContext) {
    if ctx.snapshot.debug_view == DebugView::PathTrace || !ctx.snapshot.particles_enabled {
        ctx.note_skip("PathTrace или частицы выключены");
        return;
    }
    let count = record_count(ctx);
    if count == 0 || !has_visible_mode(ctx, None) {
        ctx.note_skip("нет видимых цветных частиц");
        return;
    }
    let stamp = ctx.gpu_stamp("particles premultiplied");
    let rt = &ctx.resources.rt;
    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("particles premultiplied"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &rt.gi_applied_mips[0],
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            },
            depth_slice: None,
        })],
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: &rt.depth,
            depth_ops: None,
            stencil_ops: None,
        }),
        timestamp_writes: stamp,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(&ctx.resources.particle_pipeline);
    pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
    pass.set_bind_group(1, ctx.resources.particle_group(), &[]);
    pass.set_vertex_buffer(0, ctx.resources.particle_quad().slice(..));
    pass.draw(0..6, 0..count);
}

pub fn run_distortion(ctx: &mut FrameContext) {
    if ctx.snapshot.debug_view == DebugView::PathTrace || !ctx.snapshot.particles_enabled {
        ctx.note_skip("PathTrace или частицы выключены");
        return;
    }
    let count = record_count(ctx);
    if count == 0 || !has_visible_mode(ctx, Some(ParticleMode::Distortion)) {
        ctx.note_skip("нет видимых distortion-частиц");
        return;
    }

    // Grab до записи: следующий forward_transparent повторит эту копию уже
    // после distortion, поэтому стекло увидит тот же искажённый фон.
    let stamp = ctx.gpu_stamp("particles distortion grab");
    let rt = &ctx.resources.rt;
    {
        let mut copy = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("particles distortion grab"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &rt.scene_color_mips[0],
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            timestamp_writes: stamp,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        copy.set_pipeline(&ctx.resources.scene_color_copy_pipeline);
        copy.set_bind_group(0, ctx.resources.frame_group(), &[]);
        copy.set_bind_group(1, ctx.resources.scene_color_copy_group(), &[]);
        copy.draw(0..3, 0..1);
    }

    let stamp = ctx.gpu_stamp("particles distortion");
    let rt = &ctx.resources.rt;
    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("particles distortion"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &rt.fogged,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            },
            depth_slice: None,
        })],
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: &rt.depth,
            depth_ops: None,
            stencil_ops: None,
        }),
        timestamp_writes: stamp,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(&ctx.resources.particle_distortion_pipeline);
    pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
    pass.set_bind_group(1, ctx.resources.particle_group(), &[]);
    pass.set_vertex_buffer(0, ctx.resources.particle_quad().slice(..));
    pass.draw(0..6, 0..count);
}
