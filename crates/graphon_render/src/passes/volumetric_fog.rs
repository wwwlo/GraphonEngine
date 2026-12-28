//! `volumetric_fog` — froxel-туман (приём Flax).
//!
//! 1) compute-рассеяние по фрокселям: солнце (с каскадными тенями), ambient
//!    и точечные света пишутся в 3D-текстуру (rgb inscatter, a экстинкция)
//!    с высотным профилем плотности; центр фрокселя джиттерится по 64
//!    фазам в хэшированном порядке, результат блендится EMA с репроецированной
//!    историей (паритетный том — ping-pong по `frame_index % 2`, см. fog_scatter.wgsl);
//! 2) фуллскрин-интеграция по лучу: march по срезам с транссмиттансом,
//!    результат (туманированная сцена) → `fogged`, вход TAA.
//!    Небо интегрируется на всю глубину — атмосферная перспектива.
//!    Выключенный туман = плотность 0: интегратор просто копирует сцену.

use crate::stage::{FrameContext, CLEAR_BLACK};

pub fn run(ctx: &mut FrameContext) {
    let parity = (ctx.frame_index % 2) as u32;
    if ctx.snapshot.fog_enabled
        || (ctx.snapshot.local_fog_enabled
            && (ctx.resources.fog_fields.stats.accepted_media > 0
                || ctx.snapshot.fog_volumes.iter().any(|v| v.shader == 0)))
    {
        scatter(ctx, parity);
    }
    // Always compose air, clouds and particles. sky.w disables *only* the
    // stale froxel sampling; the HDR/TAA and reactive outputs are still written.
    fog_apply(ctx, parity);
    if ctx.snapshot.local_fog_enabled {
        volume_apply(ctx);
    }
}

fn scatter(ctx: &mut FrameContext, parity: u32) {
    let grid = ctx.resources.fog_grid;
    let stamp = ctx.gpu_stamp_compute("fog scatter");
    let mut compute = ctx
        .encoder
        .begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("fog scatter"),
            timestamp_writes: stamp,
        });
    compute.set_pipeline(&ctx.resources.fog_scatter_pipeline);
    compute.set_bind_group(0, ctx.resources.frame_group_compute(), &[]);
    compute.set_bind_group(1, ctx.resources.fog_scatter_group(parity), &[]);
    compute.dispatch_workgroups(grid.0.div_ceil(4), grid.1.div_ceil(4), grid.2.div_ceil(4));
    drop(compute);

    if let Some(filter) = ctx
        .resources
        .rt
        .signal_filters
        .as_ref()
        .and_then(|f| f.fog.as_ref())
    {
        ctx.note_pass("froxel variance-guided atrous");
        filter.run(ctx.encoder, parity as usize);
    }
}

fn fog_apply(ctx: &mut FrameContext, parity: u32) {
    let stamp = ctx.gpu_stamp("fog apply");
    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("fog apply"),
        color_attachments: &[
            Some(wgpu::RenderPassColorAttachment {
                view: &ctx.resources.rt.fogged,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: CLEAR_BLACK,
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            }),
            Some(wgpu::RenderPassColorAttachment {
                view: &ctx.resources.rt.fog_mask,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: CLEAR_BLACK,
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            }),
        ],
        depth_stencil_attachment: None,
        timestamp_writes: stamp,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(&ctx.resources.fog_apply_pipeline);
    let air = ctx
        .resources
        .atmosphere
        .as_ref()
        .map_or(&ctx.resources.neutral_air, |a| &a.group);
    pass.set_bind_group(2, air, &[]);
    pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
    let group = ctx
        .resources
        .rt
        .signal_filters
        .as_ref()
        .and_then(|f| f.fog.as_ref())
        .map_or_else(
            || ctx.resources.fog_apply_group(parity),
            |f| f.apply_group(),
        );
    pass.set_bind_group(1, group, &[]);
    pass.draw(0..3, 0..1);
}

/// Shader Graph Volume: premultiplied Beer-Lambert result is composited
/// after the legacy froxel pass into the same TAA input/reactive mask.
fn volume_apply(ctx: &mut FrameContext) {
    if ctx.resources.volume_runtime.draws.is_empty() {
        return;
    }
    let runtime = &ctx.resources.volume_runtime;
    let segments = runtime.segments();
    if let Some((images, record, _)) = segments {
        if !images.recorded.load(std::sync::atomic::Ordering::Relaxed) {
            let stamp = ctx.gpu_stamp("sg volume segment capture");
            let attachment = |view| {
                Some(wgpu::RenderPassColorAttachment {
                    view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: CLEAR_BLACK,
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })
            };
            let mut capture = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("sg volume segment capture"),
                color_attachments: &[attachment(&images.transport), attachment(&images.witness)],
                depth_stencil_attachment: None,
                timestamp_writes: stamp,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            capture.set_pipeline(record);
            capture.set_bind_group(0, ctx.resources.frame_group(), &[]);
            capture.set_bind_group(1, &runtime.draws[0].group, &[]);
            capture.set_bind_group(2, &images.record_group, &[]);
            capture.draw(0..3, 0..1);
            drop(capture);
            images
                .recorded
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }
    let stamp = ctx.gpu_stamp(if segments.is_some() {
        "sg volume segment apply"
    } else {
        "sg volume"
    });
    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("sg volume"),
        color_attachments: &[
            Some(wgpu::RenderPassColorAttachment {
                view: &ctx.resources.rt.fogged,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            }),
            Some(wgpu::RenderPassColorAttachment {
                view: &ctx.resources.rt.fog_mask,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            }),
        ],
        depth_stencil_attachment: None,
        timestamp_writes: stamp,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
    for draw in &ctx.resources.volume_runtime.draws {
        let Some(pipeline) = ctx
            .resources
            .volume_runtime
            .variants
            .get(draw.variant)
            .and_then(|v| v.pipeline.as_ref())
        else {
            continue;
        };
        if let Some((images, _, apply)) = segments.filter(|_| draw.replay) {
            pass.set_pipeline(apply);
            pass.set_bind_group(2, &images.apply_group, &[]);
        } else {
            pass.set_pipeline(pipeline);
            // Do not keep a cached texture group bound on a non-cache pipeline.
            if segments.is_some() {
                pass.set_bind_group(2, None::<&wgpu::BindGroup>, &[]);
            }
        }
        pass.set_bind_group(1, &draw.group, &[]);
        pass.draw(0..3, 0..1);
    }
}
