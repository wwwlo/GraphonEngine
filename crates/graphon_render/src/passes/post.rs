//! `post_composite`, `cas_sharpen` — пост-обработка.
//!
//! Композит (урок Flax): exposure + ACES-fit тонмаппинг + виньетка одним
//! фуллскрин-блитом в промежуточный sRGB-таргет; он же выводит debug views.
//! CAS — фаза 3.

use crate::stage::{fullscreen_draw, FrameContext, CLEAR_BLACK};

#[path = "post/local_graph_mix.rs"]
mod local_graph_mix;
pub(crate) use local_graph_mix::LocalGraphMix;

/// Keep the original global ordinal for the parameter page even when a sibling
/// fails to compile or runs at a different injection point.
fn draw_graph(
    ctx: &mut FrameContext,
    (page, variant): (usize, usize),
    source: usize,
    dst: &wgpu::TextureView,
    label: &'static str,
    ordinal: usize,
) {
    let stamp = ctx.gpu_stamp(format!("{label} {ordinal}"));
    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: dst,
            resolve_target: None,
            depth_slice: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                store: wgpu::StoreOp::Store,
            },
        })],
        timestamp_writes: stamp,
        ..Default::default()
    });
    pass.set_pipeline(
        &ctx.resources
            .surface_variant(variant)
            .post
            .as_ref()
            .expect("prepared post pipeline")
            .0,
    );
    pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
    pass.set_bind_group(
        1,
        ctx.resources.post_group(source),
        &[crate::resources::sg_params_page_offset(
            crate::resources::MAX_GRAPH_DRAWS + page,
        )],
    );
    pass.draw(0..3, 0..1);
    let strength = ctx.snapshot.local_post.graph_weight(page);
    if strength < 1.0 {
        // The graph result is already in this attachment; add the original input
        // using fixed-function color blending, not a sampled destination. This
        // works also for raw authored shaders and never touches TAA history.
        let pipelines = ctx
            .resources
            .local_graph_mix
            .as_ref()
            .expect("prepared graph blend");
        pipelines.blend_original(&mut pass, source, strength);
    }
}

pub fn run_shader_post(ctx: &mut FrameContext) {
    let plan = ctx.post_plan;
    if plan.graphs.is_empty() {
        ctx.note_skip("no active HDR post graphs");
        return;
    }
    let mut source = plan.input(crate::snapshot::PostEffect::ShaderGraphs);
    for (i, &graph) in plan.graphs.iter().enumerate() {
        draw_graph(
            ctx,
            graph,
            source.binding(ctx.frame_index),
            source.next_target(&ctx.resources.rt),
            "shader post",
            i,
        );
        source = source.next();
    }
}

pub(crate) fn run_before_taa(ctx: &mut FrameContext) {
    let graphs = &ctx.post_plan.before_taa;
    for (i, &graph) in graphs.iter().enumerate() {
        let (src, dst) = crate::post_chain::PostSource::before_taa(i, graphs.len());
        draw_graph(
            ctx,
            graph,
            src as usize,
            dst.view(&ctx.resources.rt),
            "post before taa",
            i,
        );
    }
}

/// Display conversion and the ordered display-referred stack. Normalized,
/// gamma-encoded channels are passed unchanged to final AA and CAS.
pub fn run_composite(ctx: &mut FrameContext) {
    if ctx.snapshot.debug_view.transparency_producers().is_some() {
        let rt = &ctx.resources.rt;
        if rt.transparency_debug.is_none() {
            crate::resources::transparency_debug::unavailable(ctx.encoder, &rt.intermediate);
        }
        // The producer has already captured the selected output into intermediate.
        return;
    }
    if ctx.snapshot.debug_view.is_vgsf() {
        let stamp = ctx.gpu_stamp("shadow VGSF debug");
        if let Some(denoiser) = &ctx.resources.rt.shadow_denoiser {
            denoiser.draw_debug(
                ctx.encoder,
                ctx.resources.frame_group(),
                &ctx.resources.rt.intermediate,
                stamp,
            );
        } else {
            // No current history: never show a stale shadow image.
            let _pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("VGSF debug unavailable"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &ctx.resources.rt.intermediate,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                timestamp_writes: stamp,
                ..Default::default()
            });
        }
        return;
    }
    let parity = (ctx.frame_index % 2) as u32;
    let stamp = ctx.gpu_stamp("post composite");
    let graphs = &ctx.post_plan.before_final_aa;
    let lut = ctx.resources.advanced_post.lut.as_ref();
    let kuwahara = ctx.resources.advanced_post.kuwahara.as_ref();
    let distortion = ctx.resources.advanced_post.distortion.as_ref();
    let mut target = crate::post_chain::PostSource::composite_target(
        graphs.len()
            + usize::from(lut.is_some())
            + usize::from(kuwahara.is_some())
            + usize::from(distortion.is_some()),
    );
    fullscreen_draw(
        ctx.encoder,
        &ctx.resources,
        "post composite",
        &ctx.resources.composite_pipeline,
        ctx.resources
            .composite_group(parity, ctx.post_plan.final_color),
        target.view(&ctx.resources.rt),
        CLEAR_BLACK,
        stamp,
    );
    if let Some(gpu) = lut {
        let next = target.next_ldr();
        gpu.encode(ctx, target, next.view(&ctx.resources.rt));
        target = next;
    }
    for (i, &graph) in graphs.iter().enumerate() {
        let next = target.next_ldr();
        draw_graph(
            ctx,
            graph,
            target as usize,
            next.view(&ctx.resources.rt),
            "post before final aa",
            i,
        );
        target = next;
    }
    if let Some(gpu) = kuwahara {
        let next = target.next_ldr();
        gpu.encode(ctx, target, next.view(&ctx.resources.rt));
        target = next;
    }
    if let Some(gpu) = distortion {
        let next = target.next_ldr();
        gpu.encode(ctx, target, next.view(&ctx.resources.rt));
        target = next;
    }
    debug_assert_eq!(target, crate::post_chain::PostSource::Display);
}

/// Contrast Adaptive Sharpening (AMD CAS, Flax): intermediate → sharpened.
/// При выключенном CAS strength=0 в uniform — passthrough. SMAA включён —
/// читает smaa_output вместо intermediate (второй вариант CAS-группы).
pub fn run_cas(ctx: &mut FrameContext) {
    if ctx.snapshot.debug_view.transparency_producers().is_some()
        && ctx.resources.rt.transparency_debug.is_none()
    {
        // Even explicitly skipping post_composite must not leak the previous frame.
        crate::resources::transparency_debug::unavailable(ctx.encoder, &ctx.resources.rt.sharpened);
        return;
    }
    let stamp = ctx.gpu_stamp("cas sharpen");
    let smaa_on = ctx.post_plan.smaa_valid;
    fullscreen_draw(
        ctx.encoder,
        &ctx.resources,
        "cas sharpen",
        &ctx.resources.cas_pipeline,
        ctx.resources.cas_group_for(smaa_on),
        &ctx.resources.rt.sharpened,
        CLEAR_BLACK,
        stamp,
    );
}
